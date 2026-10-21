#define _DARWIN_C_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include "util/disk_cache.h"
#include "util/disk_cache_os.h"

static unsigned checks;
static bool track_allocations;
static size_t largest_allocation;

void *
msc_test_malloc(size_t size)
{
   if (track_allocations) {
      if (size > largest_allocation) largest_allocation = size;
      if (size > 8192) return NULL;
   }
   return malloc(size);
}
#define CHECK(x) do { ++checks; if (!(x)) { fprintf(stderr, "check %u failed: %s\n", checks, #x); abort(); } } while (0)

static void
miss(struct disk_cache *cache, const cache_key key)
{
   size_t size = 7;
   largest_allocation = 0;
   track_allocations = true;
   void *data = disk_cache_get(cache, key, &size);
   track_allocations = false;
   CHECK(data == NULL && size == 0);
   CHECK(largest_allocation <= 2048);
}

static void
write_file(const char *path, const void *data, size_t size)
{
   int fd = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0600);
   CHECK(fd >= 0);
   CHECK(write(fd, data, size) == (ssize_t)size);
   CHECK(close(fd) == 0);
}

int
main(int argc, char **argv)
{
   CHECK(argc == 2);
   CHECK(setenv("MESA_SHADER_CACHE_DIR", argv[1], 1) == 0);
   CHECK(setenv("MESA_SHADER_CACHE_DISABLE", "false", 1) == 0);
   CHECK(setenv("MESA_DISK_CACHE_SINGLE_FILE", "false", 1) == 0);
   CHECK(setenv("MESA_DISK_CACHE_DATABASE", "false", 1) == 0);
   CHECK(setenv("MESA_DISK_CACHE_MULTI_FILE", "true", 1) == 0);
   CHECK(setenv("MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ", "false", 1) == 0);
   struct disk_cache *cache = disk_cache_create_limited("msc-outer-test", "make_check_uncompressed", 0, 1024);
   CHECK(cache != NULL && cache->max_entry_size == 1024);
   cache_key key;
   const unsigned char payload[] = "bounded cache payload";
   disk_cache_compute_key(cache, payload, sizeof(payload), key);
   disk_cache_put(cache, key, payload, sizeof(payload), NULL);
   disk_cache_wait_for_idle(cache);
   size_t size = 0;
   void *data = disk_cache_get(cache, key, &size);
   CHECK(data && size == sizeof(payload) && !memcmp(data, payload, size));
   free(data);
   char *path = disk_cache_get_cache_filename(cache, key);
   CHECK(path != NULL);
   struct stat st;
   CHECK(stat(path, &st) == 0 && st.st_size > (off_t)sizeof(payload) && st.st_size < 4096);
   size_t file_size = st.st_size;
   unsigned char *original = malloc(file_size);
   CHECK(original != NULL);
   int fd = open(path, O_RDONLY);
   CHECK(fd >= 0 && read(fd, original, file_size) == (ssize_t)file_size && close(fd) == 0);
   size_t cf_offset = file_size - sizeof(payload) - sizeof(struct cache_entry_file_data);
   unsigned char *bad = malloc(file_size);
   CHECK(bad != NULL);
   memcpy(bad, original, file_size);
   uint32_t large_declared = UINT32_MAX;
   memcpy(bad + cf_offset + sizeof(uint32_t), &large_declared, sizeof(large_declared));
   write_file(path, bad, file_size);
   miss(cache, key);
   memcpy(bad, original, file_size);
   bad[0] ^= 1;
   write_file(path, bad, file_size);
   miss(cache, key);
   unsigned char oversized[4096] = {0};
   write_file(path, oversized, sizeof(oversized));
   miss(cache, key);
   CHECK(unlink(path) == 0);
   char *target;
   CHECK(asprintf(&target, "%s.target", path) > 0);
   write_file(target, original, file_size);
   CHECK(symlink(target, path) == 0);
   miss(cache, key);
   CHECK(unlink(path) == 0);
   CHECK(mkfifo(path, 0600) == 0);
   miss(cache, key);
   CHECK(unlink(path) == 0);
   CHECK(mkdir(path, 0700) == 0);
   miss(cache, key);
   CHECK(rmdir(path) == 0);
   write_file(path, original, file_size);
   data = disk_cache_get(cache, key, &size);
   CHECK(data && size == sizeof(payload) && !memcmp(data, payload, size));
   free(data);
   disk_cache_destroy(cache);
   const char *backends[] = {"MESA_DISK_CACHE_SINGLE_FILE", "MESA_DISK_CACHE_DATABASE", "MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ"};
   for (unsigned i = 0; i < sizeof(backends) / sizeof(backends[0]); i++) {
      CHECK(setenv(backends[i], "true", 1) == 0);
      CHECK(disk_cache_create_limited("msc-outer-test", "make_check_uncompressed", 0, 1024) == NULL);
      CHECK(setenv(backends[i], "false", 1) == 0);
   }
   CHECK(disk_cache_create_limited("msc-outer-test", "make_check_uncompressed", 0, 0) == NULL);
   free(target); free(path); free(original); free(bad);
   printf("MSC_CACHE_OUTER_OK checks=%u largest_test_file=4096 declared_size=UINT32_MAX\n", checks);
   return 0;
}
