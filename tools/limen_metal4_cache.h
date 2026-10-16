/* SPDX-License-Identifier: MIT
 * Local KK bridge helper. Source libraries are still requested from Metal;
 * archive hits below prove PSO binary reuse, not zero compiler-service work.
 */
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <objc/runtime.h>
#include <sys/file.h>
#include <fcntl.h>
#include <unistd.h>

@interface LimenMetal4Cache : NSObject {
@public
   NSString *directory;
   id<MTLDevice> device;
   id<MTL4PipelineDataSetSerializer> serializer;
   NSArray<id<MTL4Archive>> *archives;
   uint64_t misses;
   NSCondition *gate;
   NSUInteger active;
   BOOL checkpoint;
   BOOL flushing;
}
- (id)initWithDevice:(id<MTLDevice>)dev descriptor:(MTL4CompilerDescriptor *)desc;
- (void)begin;
- (void)end:(BOOL)miss;
- (void)flush;
@end

@implementation LimenMetal4Cache
- (id)initWithDevice:(id<MTLDevice>)dev descriptor:(MTL4CompilerDescriptor *)desc
{
   if (!(self = [super init]))
      return nil;
   device = [dev retain];
   gate = [[NSCondition alloc] init];
   const char *override = getenv("LIMEN_KK_METAL_CACHE_DIR");
   if (override && !strcmp(override, "0"))
      return self;
   NSString *root = override ? [NSString stringWithUTF8String:override] :
      [NSHomeDirectory() stringByAppendingPathComponent:@"Library/Caches/Limen/Shaders/v1/metal4"];
   if (![root isAbsolutePath])
      return self;
   /* registryID belongs to the I/O registry lifetime, not a persistent cache
    * identity. Names/architecture survive worker, bundle and host restarts;
    * Metal still validates each archive against the actual device/OS.
    */
   NSString *identity = [NSString stringWithFormat:@"%@:%@", dev.name, dev.architecture.name];
   uint64_t identityHash = 14695981039346656037ull;
   for (const unsigned char *p = (const unsigned char *)identity.UTF8String; *p; p++)
      identityHash = (identityHash ^ *p) * 1099511628211ull;
   directory = [[root stringByAppendingPathComponent:
      [NSString stringWithFormat:@"device-%016llx", (unsigned long long)identityHash]] retain];
   NSError *error = nil;
   if (![[NSFileManager defaultManager] createDirectoryAtPath:directory
      withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions:@0700} error:&error]) {
      fprintf(stderr, "LIMEN_METAL_CACHE:disabled:create-directory:%s\n", error.localizedDescription.UTF8String);
      [directory release]; directory = nil;
      return self;
   }
   NSMutableArray *loaded = [NSMutableArray array];
   for (NSString *name in [[[NSFileManager defaultManager] contentsOfDirectoryAtPath:directory error:NULL] sortedArrayUsingSelector:@selector(compare:)]) {
      if (![name hasSuffix:@".metalarc"])
         continue;
      NSString *path = [directory stringByAppendingPathComponent:name];
      NSDictionary *attrs = [[NSFileManager defaultManager] attributesOfItemAtPath:path error:NULL];
      if (![attrs[NSFileType] isEqual:NSFileTypeRegular] || [attrs[NSFileSize] unsignedLongLongValue] > 64ull*1024*1024)
         continue;
      id<MTL4Archive> archive = [dev newArchiveWithURL:[NSURL fileURLWithPath:path] error:&error];
      if (archive) {
         [loaded addObject:archive];
         [archive release];
      } else {
         fprintf(stderr, "LIMEN_METAL_CACHE:archive-rejected:%s\n", error.localizedDescription.UTF8String);
      }
   }
   archives = [loaded copy];
   MTL4PipelineDataSetSerializerDescriptor *config = [[[MTL4PipelineDataSetSerializerDescriptor alloc] init] autorelease];
   config.configuration = MTL4PipelineDataSetSerializerConfigurationCaptureBinaries;
   serializer = [dev newPipelineDataSetSerializerWithDescriptor:config];
   desc.pipelineDataSetSerializer = serializer;
   fprintf(stderr, "LIMEN_METAL_CACHE:loaded=%zu:path=%s\n", (size_t)archives.count, directory.UTF8String);
   return self;
}
- (void)begin
{
   [gate lock];
   while (checkpoint || flushing)
      [gate wait];
   active++;
   [gate unlock];
}
- (void)end:(BOOL)miss
{
   [gate lock];
   if (miss) misses++;
   active--;
   if (serializer && misses >= 128) checkpoint = YES;
   if (!active && checkpoint) {
      flushing = YES;
      [gate unlock];
      [self flush];
      [gate lock];
      checkpoint = NO;
      flushing = NO;
      [gate broadcast];
   }
   [gate unlock];
}
- (void)flush
{
   /* Final compiler release, or a checkpoint after active calls drain.
    * New calls are blocked only during the checkpoint, never per compile.
    */
   if (!directory || !serializer || !misses)
      return;
   NSString *lockPath = [directory stringByAppendingPathComponent:@".lock"];
   int lock = open(lockPath.fileSystemRepresentation, O_RDWR|O_CREAT|O_NOFOLLOW|O_CLOEXEC, 0600);
   if (lock < 0)
      return;
   if (flock(lock, LOCK_EX)) { close(lock); return; }
   NSString *temporary = [directory stringByAppendingPathComponent:
      [NSString stringWithFormat:@".%@.tmp", NSUUID.UUID.UUIDString]];
   NSError *error = nil;
   NSFileManager *fm = [NSFileManager defaultManager];
   BOOL saved = [serializer serializeAsArchiveAndFlushToURL:[NSURL fileURLWithPath:temporary] error:&error];
   uint64_t bytes = [[fm attributesOfItemAtPath:temporary error:NULL][NSFileSize] unsignedLongLongValue];
   if (saved && bytes && bytes <= 64ull*1024*1024) {
      int fd = open(temporary.fileSystemRepresentation, O_RDONLY|O_NOFOLLOW|O_CLOEXEC);
      saved = fd >= 0 && fsync(fd) == 0;
      if (fd >= 0) close(fd);
      NSString *final = [directory stringByAppendingPathComponent:
         [NSString stringWithFormat:@"%020llu-%@.metalarc", (unsigned long long)(NSDate.date.timeIntervalSince1970*1000000), NSUUID.UUID.UUIDString]];
      saved = saved && [fm moveItemAtPath:temporary toPath:final error:&error];
      if (saved) {
         id<MTL4Archive> archive = [device newArchiveWithURL:[NSURL fileURLWithPath:final] error:&error];
         if (archive) {
            NSMutableArray *next = [NSMutableArray arrayWithArray:archives ?: @[]];
            [next addObject:archive];
            [archive release];
            while (next.count > 16) [next removeObjectAtIndex:0];
            [archives release]; archives = [next copy];
         }
      }
   } else saved = NO;
   [fm removeItemAtPath:temporary error:NULL];
   /* Segments avoid overwriting another worker's binaries. Eviction bounds
    * storage across upgrades; Metal validates archive/device compatibility.
    */
   NSArray *names = [[fm contentsOfDirectoryAtPath:directory error:NULL] sortedArrayUsingSelector:@selector(compare:)];
   uint64_t total = 0;
   NSUInteger count = 0;
   for (NSString *name in [names reverseObjectEnumerator]) {
      if (![name hasSuffix:@".metalarc"]) continue;
      NSString *path = [directory stringByAppendingPathComponent:name];
      uint64_t size = [[fm attributesOfItemAtPath:path error:NULL][NSFileSize] unsignedLongLongValue];
      if (++count > 16 || total + size > 256ull*1024*1024)
         [fm removeItemAtPath:path error:NULL];
      else total += size;
   }
   fprintf(stderr, "LIMEN_METAL_CACHE:store:saved=%d:bytes=%llu:retained=%llu:misses=%llu%s%s\n",
      saved, (unsigned long long)bytes, (unsigned long long)total, (unsigned long long)misses,
      error ? ":error=" : "", error ? error.localizedDescription.UTF8String : "");
   misses = 0;
   close(lock);
}
- (void)dealloc
{
   [directory release]; [device release]; [serializer release]; [archives release]; [gate release];
   [super dealloc];
}
@end

static char limen_metal4_cache_key;
static inline LimenMetal4Cache *limen_metal4_cache(id<MTL4Compiler> compiler)
{
   return objc_getAssociatedObject(compiler, &limen_metal4_cache_key);
}

static inline id<MTLComputePipelineState>
limen_metal4_compute(id<MTL4Compiler> compiler, MTL4ComputePipelineDescriptor *desc, NSError **error)
{
   LimenMetal4Cache *cache = limen_metal4_cache(compiler);
   [cache begin];
   for (id<MTL4Archive> archive in (cache ? cache->archives : nil)) {
      id<MTLComputePipelineState> pipeline = [archive newComputePipelineStateWithDescriptor:desc error:NULL];
      if (pipeline) {
         fprintf(stderr, "LIMEN_METAL_CACHE:kind=compute:archive-hit=1:pipeline-compile-required=0\n");
         [cache end:NO];
         return pipeline;
      }
   }
   fprintf(stderr, "LIMEN_METAL_CACHE:kind=compute:archive-hit=0:pipeline-compile-required=1:previously-seen=%d\n", cache && cache->archives.count > 0);
   id<MTLComputePipelineState> pipeline = [compiler newComputePipelineStateWithDescriptor:desc compilerTaskOptions:nil error:error];
   [cache end:pipeline != nil];
   return pipeline;
}

static inline id<MTLRenderPipelineState>
limen_metal4_render_linked(id<MTL4Compiler> compiler, MTL4PipelineDescriptor *desc,
                         MTL4RenderPipelineDynamicLinkingDescriptor *link, NSError **error)
{
   LimenMetal4Cache *cache = limen_metal4_cache(compiler);
   [cache begin];
   for (id<MTL4Archive> archive in (cache ? cache->archives : nil)) {
      id<MTLRenderPipelineState> pipeline = link ?
         [archive newRenderPipelineStateWithDescriptor:desc dynamicLinkingDescriptor:link error:NULL] :
         [archive newRenderPipelineStateWithDescriptor:desc error:NULL];
      if (pipeline) {
         fprintf(stderr, "LIMEN_METAL_CACHE:kind=render:archive-hit=1:pipeline-compile-required=0\n");
         [cache end:NO];
         return pipeline;
      }
   }
   fprintf(stderr, "LIMEN_METAL_CACHE:kind=render:archive-hit=0:pipeline-compile-required=1:previously-seen=%d\n", cache && cache->archives.count > 0);
   id<MTLRenderPipelineState> pipeline = link ?
      [compiler newRenderPipelineStateWithDescriptor:desc dynamicLinkingDescriptor:link compilerTaskOptions:nil error:error] :
      [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:nil error:error];
   [cache end:pipeline != nil];
   return pipeline;
}

static inline id<MTLRenderPipelineState>
limen_metal4_render(id<MTL4Compiler> compiler, MTL4PipelineDescriptor *desc, NSError **error)
{
   return limen_metal4_render_linked(compiler, desc, nil, error);
}

static inline id<MTL4BinaryFunction>
limen_metal4_binary(id<MTL4Compiler> compiler, MTL4BinaryFunctionDescriptor *desc, NSError **error)
{
   LimenMetal4Cache *cache = limen_metal4_cache(compiler);
   [cache begin];
   for (id<MTL4Archive> archive in (cache ? cache->archives : nil)) {
      id<MTL4BinaryFunction> function = nil;
      @try {
         function = [archive newBinaryFunctionWithDescriptor:desc error:NULL];
      } @catch (NSException *exception) {
         fprintf(stderr, "LIMEN_METAL_CACHE:binary-archive-exception=%s:reason=%s\n",
                 exception.name.UTF8String, exception.reason.UTF8String);
      }
      if (function) {
         fprintf(stderr, "LIMEN_METAL_CACHE:kind=binary-function:archive-hit=1:binary-compile-required=0\n");
         [cache end:NO];
         return function;
      }
   }
   fprintf(stderr, "LIMEN_METAL_CACHE:kind=binary-function:archive-hit=0:binary-compile-required=1:previously-seen=%d\n",
           cache && cache->archives.count > 0);
   id<MTL4BinaryFunction> function = [compiler newBinaryFunctionWithDescriptor:desc compilerTaskOptions:nil error:error];
   [cache end:function != nil];
   return function;
}
