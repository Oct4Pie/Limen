/* Exercise the production storage header with a deliberately tiny driver. */
#include <assert.h>
#include <errno.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <pthread.h>
#include <limits.h>
#define VK_NULL_HANDLE NULL
#define VK_UUID_SIZE 16
#define VK_SUCCESS 0
#define VK_PIPELINE_CACHE_HEADER_VERSION_ONE 1
#define VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO 1
#define VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES 2
#define VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2 3
typedef int VkResult;
typedef void *VkDevice;
typedef void *VkPhysicalDevice;
struct blob { uint32_t header[4]; uint8_t uuid[16]; uint64_t bits; };
typedef struct blob *VkPipelineCache;
typedef struct { uint32_t vendorID, deviceID; uint8_t pipelineCacheUUID[16]; } VkPhysicalDeviceProperties;
typedef struct { int sType; void *pNext; unsigned driverID; char driverName[32]; } VkPhysicalDeviceDriverProperties;
typedef struct { int sType; void *pNext; VkPhysicalDeviceProperties properties; } VkPhysicalDeviceProperties2;
typedef struct { int sType; size_t initialDataSize; const void *pInitialData; } VkPipelineCacheCreateInfo;
struct object { union { VkDevice device; VkPhysicalDevice physical_device; } handle; };
struct vkr_physical_device {
 struct object base;
 VkPhysicalDeviceProperties properties;
 struct { void (*GetPhysicalDeviceProperties2)(VkPhysicalDevice, VkPhysicalDeviceProperties2 *); } proc_table;
};
struct vkr_device {
 struct object base;
 struct vkr_physical_device *physical_device;
 pthread_rwlock_t limen_cache_lock;
 VkPipelineCache limen_cache;
 unsigned limen_cache_dirty;
 uint64_t limen_cache_checkpoint_ns;
 char limen_cache_path[PATH_MAX];
 struct {
 VkResult (*CreatePipelineCache)(VkDevice, const VkPipelineCacheCreateInfo *, void *, VkPipelineCache *);
 void (*DestroyPipelineCache)(VkDevice, VkPipelineCache, void *);
 VkResult (*MergePipelineCaches)(VkDevice, VkPipelineCache, unsigned, const VkPipelineCache *);
 VkResult (*GetPipelineCacheData)(VkDevice, VkPipelineCache, size_t *, void *);
 } proc_table;
};
#define vkr_log(...) do { fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); } while (0)
#include "limen_pipeline_cache.h"
static struct vkr_physical_device physical;
static bool fail_export, oversize;
static size_t export_size = sizeof(struct blob), imported_size;
static void props(VkPhysicalDevice unused, VkPhysicalDeviceProperties2 *p) {
 (void)unused; p->properties=physical.properties;
 VkPhysicalDeviceDriverProperties *driver=p->pNext;
 driver->driverID=7; strcpy(driver->driverName,"test-driver");
}
static VkResult create(VkDevice d, const VkPipelineCacheCreateInfo *i, void *a, VkPipelineCache *out) {
 (void)d; (void)a;
 *out=calloc(1,sizeof(**out)); assert(*out);
 (*out)->header[0]=32; (*out)->header[1]=1; (*out)->header[2]=11; (*out)->header[3]=22;
 memcpy((*out)->uuid,physical.properties.pipelineCacheUUID,16);
 if(i->initialDataSize) {
  assert(i->initialDataSize>=sizeof(**out));
  imported_size=i->initialDataSize;
  if(i->initialDataSize>sizeof(**out))
   assert(((const unsigned char *)i->pInitialData)[i->initialDataSize-1]==0x5a);
  memcpy(*out,i->pInitialData,sizeof(**out));
 }
 return VK_SUCCESS;
}
static void destroy(VkDevice d,VkPipelineCache c,void *a) { (void)d; (void)a; free(c); }
static VkResult merge(VkDevice d,VkPipelineCache c,unsigned count,const VkPipelineCache *src) {
 (void)d; for(unsigned i=0;i<count;i++) c->bits|=src[i]->bits; return VK_SUCCESS;
}
static VkResult data(VkDevice d,VkPipelineCache c,size_t *size,void *dst) {
 (void)d; if(fail_export) return -1;
 if(!dst) { *size=oversize ? LIMEN_PIPELINE_CACHE_LIMIT+1 : export_size; return VK_SUCCESS; }
 assert(*size>=export_size); memset(dst,0x5a,export_size);
 memcpy(dst,c,sizeof(*c)); *size=export_size; return VK_SUCCESS;
}
static struct vkr_device device(void) {
 struct vkr_device d={0}; d.physical_device=&physical;
 d.proc_table.CreatePipelineCache=create; d.proc_table.DestroyPipelineCache=destroy;
 d.proc_table.MergePipelineCaches=merge; d.proc_table.GetPipelineCacheData=data;
 return d;
}
int main(int argc,char **argv) {
 assert(argc==2); setenv("LIMEN_VKR_CACHE_DIR",argv[1],1);
 physical.properties.vendorID=11; physical.properties.deviceID=22;
 memset(physical.properties.pipelineCacheUUID,0x55,16);
 physical.proc_table.GetPhysicalDeviceProperties2=props;
 struct vkr_device a=device(), b=device();
 limen_cache_init(&a); limen_cache_init(&b); assert(a.limen_cache && b.limen_cache);
 a.limen_cache->bits=1; a.limen_cache_dirty=1; limen_cache_store(&a);
 b.limen_cache->bits=2; b.limen_cache_dirty=1; limen_cache_store(&b);
 struct vkr_device c=device(); limen_cache_init(&c); assert(c.limen_cache->bits==3);
 c.limen_cache->bits=4; c.limen_cache_dirty=1; fail_export=true; limen_cache_store(&c); fail_export=false;
 struct vkr_device e=device(); limen_cache_init(&e); assert(e.limen_cache->bits==3);
 oversize=true; e.limen_cache_dirty=1; limen_cache_store(&e); oversize=false;
 struct vkr_device f=device(); limen_cache_init(&f); assert(f.limen_cache->bits==3);
 physical.properties.pipelineCacheUUID[0]=0x44;
 struct vkr_device g=device(); limen_cache_init(&g); assert(g.limen_cache->bits==0);
 /* Reject truncated data, and leave the previous file intact on failed export. */
 FILE *file=fopen(g.limen_cache_path,"wb"); assert(file); fputs("bad",file); fclose(file);
 struct vkr_device h=device(); limen_cache_init(&h); assert(h.limen_cache->bits==0);
 a.limen_cache_dirty=b.limen_cache_dirty=c.limen_cache_dirty=0;
 e.limen_cache_dirty=f.limen_cache_dirty=g.limen_cache_dirty=h.limen_cache_dirty=0;
 limen_cache_finish(&a,true); limen_cache_finish(&b,true); limen_cache_finish(&c,true);
 limen_cache_finish(&e,true); limen_cache_finish(&f,true); limen_cache_finish(&g,true); limen_cache_finish(&h,true);
 /* A real blob above the old 64 MiB cutoff must survive both save and load.
  * Throttling periodic checkpoints must not suppress the final flush.
  */
 char large_root[PATH_MAX];
 assert(snprintf(large_root,sizeof(large_root),"%s/large",argv[1])<(int)sizeof(large_root));
 setenv("LIMEN_VKR_CACHE_DIR",large_root,1);
 struct vkr_device large=device(); limen_cache_init(&large);
 assert(!limen_cache_checkpoint_due(&large));
 large.limen_cache_checkpoint_ns=limen_cache_clock()-LIMEN_PIPELINE_CACHE_CHECKPOINT_NS;
 assert(limen_cache_checkpoint_due(&large));
 export_size=65u*1024u*1024u;
 large.limen_cache->bits=8; large.limen_cache_dirty=1;
 limen_cache_finish(&large,true);
 imported_size=0;
 struct vkr_device reloaded=device(); limen_cache_init(&reloaded);
 assert(imported_size==export_size && reloaded.limen_cache->bits==8);
 assert(!limen_cache_checkpoint_due(&reloaded));
 limen_cache_finish(&reloaded,true);
 puts("HOST_CACHE_STORAGE_PASS:cross-worker-merge,reload,export-failure,limit,UUID,truncation");
 puts("HOST_CACHE_LARGE_PASS:65MiB-save-reload,checkpoint-throttle,final-flush");
}
