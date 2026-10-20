/* SPDX-License-Identifier: MIT
 * Limen host cache storage. Included after vkr_device/physical_device.h.
 * A driver cache hit can still require Metal work; this is persistence, not
 * compilation telemetry. No guest paths or guest-supplied file names are used.
 */
#ifndef LIMEN_PIPELINE_CACHE_H
#define LIMEN_PIPELINE_CACHE_H
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdio.h>
#pragma push_macro("LIST_ENTRY")
#undef LIST_ENTRY
#include <sys/file.h>
#pragma pop_macro("LIST_ENTRY")
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

/* Shared by all titles on this driver/device. Warframe alone exceeds 64 MiB.
 * Keep the same bound on import/export, and don't snapshot large blobs at
 * every small batch of pipeline calls while a game is loading.
 */
#define LIMEN_PIPELINE_CACHE_LIMIT (1024u * 1024u * 1024u)
#define LIMEN_PIPELINE_CACHE_CHECKPOINT_NS (60ull * 1000 * 1000 * 1000)

static inline uint64_t
limen_cache_clock(void)
{
   struct timespec now;
   if (clock_gettime(CLOCK_MONOTONIC, &now))
      return 0;
   return (uint64_t)now.tv_sec * 1000000000ull + now.tv_nsec;
}

/* Caller holds the cache write lock. Final/device-cache destruction still
 * forces a store, regardless of this periodic-checkpoint policy.
 */
static inline bool
limen_cache_checkpoint_due(struct vkr_device *dev)
{
   uint64_t now = limen_cache_clock();
   return now && now >= dev->limen_cache_checkpoint_ns &&
          now - dev->limen_cache_checkpoint_ns >= LIMEN_PIPELINE_CACHE_CHECKPOINT_NS;
}

static inline void
limen_cache_mkdirs(char *path)
{
   for (char *p = path + 1; *p; p++) {
      if (*p == '/') {
         *p = 0;
         mkdir(path, 0700);
         *p = '/';
      }
   }
   mkdir(path, 0700);
}

static inline void *
limen_cache_read(struct vkr_device *dev, size_t *size)
{
   *size = 0;
   int fd = open(dev->limen_cache_path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
   if (fd < 0)
      return NULL;
   struct stat st;
   void *data = NULL;
   if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size < 32 ||
       st.st_size > LIMEN_PIPELINE_CACHE_LIMIT)
      goto out;
   data = malloc(st.st_size);
   if (!data)
      goto out;
   size_t done = 0;
   while (done < (size_t)st.st_size) {
      ssize_t n = read(fd, (char *)data + done, st.st_size - done);
      if (n < 0 && errno == EINTR)
         continue;
      if (n <= 0) {
         free(data);
         data = NULL;
         goto out;
      }
      done += n;
   }
   /* Reject incompatible/truncated headers before passing opaque data to a
    * driver. Its remaining payload validation is still the driver's job.
    */
   uint32_t header[4];
   memcpy(header, data, sizeof(header));
   const VkPhysicalDeviceProperties *p = &dev->physical_device->properties;
   if (header[0] < 32 || header[0] > done ||
       header[1] != VK_PIPELINE_CACHE_HEADER_VERSION_ONE ||
       header[2] != p->vendorID || header[3] != p->deviceID ||
       memcmp((char *)data + 16, p->pipelineCacheUUID, VK_UUID_SIZE)) {
      vkr_log("LIMEN_PIPELINE_CACHE:incompatible-or-invalid-header:path=%s", dev->limen_cache_path);
      free(data);
      data = NULL;
      goto out;
   }
   *size = done;
out:
   close(fd);
   return data;
}

static inline void
limen_cache_init(struct vkr_device *dev)
{
   pthread_rwlock_init(&dev->limen_cache_lock, NULL);
   dev->limen_cache_checkpoint_ns = limen_cache_clock();
   const char *root = getenv("LIMEN_VKR_CACHE_DIR");
   char directory[PATH_MAX];
   if (root && !strcmp(root, "0")) {
      vkr_log("LIMEN_PIPELINE_CACHE:disabled:explicit-policy");
      return;
   }
   if (!root) {
      const char *home = getenv("HOME");
      if (!home || home[0] != '/')
         return;
      if (snprintf(directory, sizeof(directory), "%s/Library/Caches/Limen/Shaders/v1", home) >= (int)sizeof(directory))
         return;
   } else if (root[0] != '/' || snprintf(directory, sizeof(directory), "%s", root) >= (int)sizeof(directory)) {
      vkr_log("LIMEN_PIPELINE_CACHE:disabled:invalid-directory");
      return;
   }
   limen_cache_mkdirs(directory);
   VkPhysicalDeviceDriverProperties driver = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
   };
   VkPhysicalDeviceProperties2 props = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
      .pNext = &driver,
   };
   dev->physical_device->proc_table.GetPhysicalDeviceProperties2(
      dev->physical_device->base.handle.physical_device, &props);
   /* Stable slot per driver/device, with UUID validation inside the file.
    * Upgrading the bundle replaces an incompatible generation instead of
    * leaving an unbounded directory for each build or worker process.
    */
   if (snprintf(dev->limen_cache_path, sizeof(dev->limen_cache_path),
                "%s/driver-%u-%08x-%08x.bin", directory, driver.driverID,
                props.properties.vendorID, props.properties.deviceID) >= (int)sizeof(dev->limen_cache_path)) {
      dev->limen_cache_path[0] = 0;
      return;
   }
   size_t size;
   void *data = limen_cache_read(dev, &size);
   VkPipelineCacheCreateInfo info = {
      .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
      .initialDataSize = size,
      .pInitialData = data,
   };
   VkResult result = dev->proc_table.CreatePipelineCache(dev->base.handle.device,
      &info, NULL, &dev->limen_cache);
   free(data);
   vkr_log("LIMEN_PIPELINE_CACHE:load:driver=%s:bytes=%zu:result=%d:path=%s",
           driver.driverName, size, result, dev->limen_cache_path);
   if (result != VK_SUCCESS)
      dev->limen_cache = VK_NULL_HANDLE;
}

/* Caller holds the device's exclusive cache lock. Disk lock protects the
 * read/merge/atomic-replace transaction across isolated renderer workers.
 */
static inline void
limen_cache_store(struct vkr_device *dev)
{
   if (!dev->limen_cache || !dev->limen_cache_dirty)
      return;
   dev->limen_cache_checkpoint_ns = limen_cache_clock();
   char lock_path[PATH_MAX], temporary[PATH_MAX];
   if (snprintf(lock_path, sizeof(lock_path), "%s.lock", dev->limen_cache_path) >= (int)sizeof(lock_path) ||
       snprintf(temporary, sizeof(temporary), "%s.XXXXXX", dev->limen_cache_path) >= (int)sizeof(temporary))
      return;
   int lock = open(lock_path, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600);
   if (lock < 0)
      return;
   if (flock(lock, LOCK_EX)) {
      close(lock);
      return;
   }
   size_t prior_size;
   void *prior_data = limen_cache_read(dev, &prior_size);
   if (prior_data) {
      VkPipelineCache previous = VK_NULL_HANDLE;
      VkPipelineCacheCreateInfo info = {
         .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
         .initialDataSize = prior_size, .pInitialData = prior_data,
      };
      if (dev->proc_table.CreatePipelineCache(dev->base.handle.device, &info, NULL, &previous) == VK_SUCCESS) {
         dev->proc_table.MergePipelineCaches(dev->base.handle.device, dev->limen_cache, 1, &previous);
         dev->proc_table.DestroyPipelineCache(dev->base.handle.device, previous, NULL);
      }
      free(prior_data);
   }
   size_t size = 0;
   VkResult result = dev->proc_table.GetPipelineCacheData(dev->base.handle.device, dev->limen_cache, &size, NULL);
   if (result != VK_SUCCESS || size > LIMEN_PIPELINE_CACHE_LIMIT || size < 32) {
      vkr_log("LIMEN_PIPELINE_CACHE:store-skipped:bytes=%zu:limit=%u:result=%d", size, LIMEN_PIPELINE_CACHE_LIMIT, result);
      dev->limen_cache_dirty = 0;
      close(lock);
      return;
   }
   void *data = malloc(size);
   if (!data) {
      close(lock);
      return;
   }
   result = dev->proc_table.GetPipelineCacheData(dev->base.handle.device, dev->limen_cache, &size, data);
   int fd = result == VK_SUCCESS ? mkstemp(temporary) : -1;
   bool saved = false;
   if (fd >= 0) {
      size_t done = 0;
      while (done < size) {
         ssize_t n = write(fd, (char *)data + done, size - done);
         if (n < 0 && errno == EINTR)
            continue;
         if (n <= 0)
            break;
         done += n;
      }
      saved = done == size && !fsync(fd);
      close(fd);
      saved = saved && !rename(temporary, dev->limen_cache_path);
      if (!saved)
         unlink(temporary);
   }
   free(data);
   vkr_log("LIMEN_PIPELINE_CACHE:store:bytes=%zu:saved=%d:path=%s", size, saved, dev->limen_cache_path);
   if (saved)
      dev->limen_cache_dirty = 0;
   close(lock);
}

static inline void
limen_cache_finish(struct vkr_device *dev, bool usable)
{
   pthread_rwlock_wrlock(&dev->limen_cache_lock);
   if (usable && dev->limen_cache) {
      limen_cache_store(dev);
      dev->proc_table.DestroyPipelineCache(dev->base.handle.device, dev->limen_cache, NULL);
   }
   pthread_rwlock_unlock(&dev->limen_cache_lock);
   pthread_rwlock_destroy(&dev->limen_cache_lock);
}
#endif
