/* SPDX-License-Identifier: MIT
 * Local KK bridge helper. Source libraries are still requested from Metal;
 * archive hits below prove PSO binary reuse, not zero compiler-service work.
 */
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <objc/runtime.h>
#include <CommonCrypto/CommonDigest.h>
#include <sys/file.h>
#include <fcntl.h>
#include <unistd.h>

static char limen_metal4_archive_path_key;
static char limen_metal4_library_source_key;

/* Callers include source, compile options and function specialization in the
 * identity. SHA-256 avoids returning the wrong binary on a short-hash collision.
 */
static inline NSString *limen_metal4_source_key(NSString *identity)
{
   NSData *data = [identity dataUsingEncoding:NSUTF8StringEncoding];
   if (data.length > UINT32_MAX)
      return nil;
   unsigned char digest[CC_SHA256_DIGEST_LENGTH];
   CC_SHA256(data.bytes, (CC_LONG)data.length, digest);
   NSMutableString *key = [NSMutableString stringWithCapacity:64];
   for (unsigned i = 0; i < sizeof(digest); i++)
      [key appendFormat:@"%02x", digest[i]];
   return key;
}

static inline void limen_metal4_tag_library(id<MTLLibrary> library, NSString *source,
                                           MTLCompileOptions *options)
{
   if (!library)
      return;
   NSString *identity = [NSString stringWithFormat:@"%@:%lu:%lu:%lu:%@",
      NSProcessInfo.processInfo.operatingSystemVersionString,
      (unsigned long)options.languageVersion, (unsigned long)options.mathMode,
      (unsigned long)options.mathFloatingPointFunctions, source];
   objc_setAssociatedObject(library, &limen_metal4_library_source_key,
      limen_metal4_source_key(identity), OBJC_ASSOCIATION_COPY_NONATOMIC);
}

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
   NSCache *binaryFunctions;
   NSMutableDictionary *archiveBodyKeys;
   NSMutableSet *pendingBodyKeys;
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
         objc_setAssociatedObject(archive, &limen_metal4_archive_path_key, path, OBJC_ASSOCIATION_COPY_NONATOMIC);
         [loaded addObject:archive];
         [archive release];
      } else {
         fprintf(stderr, "LIMEN_METAL_CACHE:archive-rejected:%s\n", error.localizedDescription.UTF8String);
      }
   }
   archives = [loaded copy];
   binaryFunctions = [[NSCache alloc] init];
   binaryFunctions.countLimit = 256;
   archiveBodyKeys = [[NSMutableDictionary alloc] init];
   pendingBodyKeys = [[NSMutableSet alloc] init];
   /* Keyed callers never probe archives without an index. AGX throws for
    * some missing binary entries instead of returning an ordinary miss.
    * Old unindexed archives remain available for PSOs and unkeyed controls.
    */
   for (id<MTL4Archive> archive in archives) {
      /* Archives and file names were loaded in the same sorted order, except
       * rejected entries. Recover the URL through a parallel association set
       * below rather than depending on their array positions.
       */
      NSString *path = objc_getAssociatedObject(archive, &limen_metal4_archive_path_key);
      NSDictionary *attrs = [[NSFileManager defaultManager] attributesOfItemAtPath:
         [path stringByAppendingString:@".body-keys.json"] error:NULL];
      if ([attrs[NSFileSize] unsignedLongLongValue] > 1024 * 1024)
         continue;
      NSData *data = [NSData dataWithContentsOfFile:[path stringByAppendingString:@".body-keys.json"]];
      id keys = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL] : nil;
      if (![keys isKindOfClass:[NSArray class]])
         continue;
      NSMutableSet *valid = [NSMutableSet set];
      for (id key in keys)
         if ([key isKindOfClass:[NSString class]] && [key length] == 64)
            [valid addObject:key];
      archiveBodyKeys[[NSValue valueWithNonretainedObject:archive]] = valid;
   }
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
   NSSet *bodyKeys = [[pendingBodyKeys copy] autorelease];
   if (saved)
      [pendingBodyKeys removeAllObjects];
   uint64_t bytes = [[fm attributesOfItemAtPath:temporary error:NULL][NSFileSize] unsignedLongLongValue];
   if (saved && bytes && bytes <= 64ull*1024*1024) {
      int fd = open(temporary.fileSystemRepresentation, O_RDONLY|O_NOFOLLOW|O_CLOEXEC);
      saved = fd >= 0 && fsync(fd) == 0;
      if (fd >= 0) close(fd);
      NSString *final = [directory stringByAppendingPathComponent:
         [NSString stringWithFormat:@"%020llu-%@.metalarc", (unsigned long long)(NSDate.date.timeIntervalSince1970*1000000), NSUUID.UUID.UUIDString]];
      saved = saved && [fm moveItemAtPath:temporary toPath:final error:&error];
      if (saved) {
         NSData *index = [NSJSONSerialization dataWithJSONObject:
            [[bodyKeys allObjects] sortedArrayUsingSelector:@selector(compare:)] options:0 error:NULL];
         BOOL indexed = [index writeToFile:[final stringByAppendingString:@".body-keys.json"]
                                  options:NSDataWritingAtomic error:NULL];
         fprintf(stderr, "LIMEN_METAL_CACHE:body-index:saved=%d:keys=%zu\n", indexed, (size_t)bodyKeys.count);
         id<MTL4Archive> archive = [device newArchiveWithURL:[NSURL fileURLWithPath:final] error:&error];
         if (archive) {
            archiveBodyKeys[[NSValue valueWithNonretainedObject:archive]] = bodyKeys;
            NSMutableArray *next = [NSMutableArray arrayWithArray:archives ?: @[]];
            [next addObject:archive];
            [archive release];
            while (next.count > 16) {
               [archiveBodyKeys removeObjectForKey:[NSValue valueWithNonretainedObject:next[0]]];
               [next removeObjectAtIndex:0];
            }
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
      if (++count > 16 || total + size > 256ull*1024*1024) {
         [fm removeItemAtPath:path error:NULL];
         [fm removeItemAtPath:[path stringByAppendingString:@".body-keys.json"] error:NULL];
      } else total += size;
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
   [binaryFunctions release]; [archiveBodyKeys release]; [pendingBodyKeys release];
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
limen_metal4_binary_keyed(id<MTL4Compiler> compiler, MTL4BinaryFunctionDescriptor *desc,
                        NSString *key, NSError **error)
{
   LimenMetal4Cache *cache = limen_metal4_cache(compiler);
   [cache begin];
   if (cache && key) {
      id<MTL4BinaryFunction> cached = [[cache->binaryFunctions objectForKey:key] retain];
      if (cached) {
         fprintf(stderr, "LIMEN_METAL_CACHE:kind=binary-function:memory-hit=1:binary-compile-required=0\n");
         [cache end:NO];
         return cached;
      }
   }
   for (id<MTL4Archive> archive in (cache ? [cache->archives reverseObjectEnumerator] : nil)) {
      if (key && ![cache->archiveBodyKeys[[NSValue valueWithNonretainedObject:archive]] containsObject:key])
         continue;
      id<MTL4BinaryFunction> function = nil;
      @try {
         function = [archive newBinaryFunctionWithDescriptor:desc error:NULL];
      } @catch (NSException *exception) {
         fprintf(stderr, "LIMEN_METAL_CACHE:binary-archive-exception=%s:reason=%s\n",
                 exception.name.UTF8String, exception.reason.UTF8String);
      }
      if (function) {
         if (key)
            [cache->binaryFunctions setObject:function forKey:key];
         fprintf(stderr, "LIMEN_METAL_CACHE:kind=binary-function:archive-hit=1:binary-compile-required=0\n");
         [cache end:NO];
         return function;
      }
   }
   fprintf(stderr, "LIMEN_METAL_CACHE:kind=binary-function:archive-hit=0:binary-compile-required=1:previously-seen=%d\n",
           cache && cache->archives.count > 0);
   id<MTL4BinaryFunction> function = [compiler newBinaryFunctionWithDescriptor:desc compilerTaskOptions:nil error:error];
   if (function && cache && key) {
      [cache->binaryFunctions setObject:function forKey:key];
      [cache->gate lock];
      [cache->pendingBodyKeys addObject:key];
      [cache->gate unlock];
   }
   [cache end:function != nil];
   return function;
}

static inline id<MTL4BinaryFunction>
limen_metal4_binary(id<MTL4Compiler> compiler, MTL4BinaryFunctionDescriptor *desc, NSError **error)
{
   NSString *key = nil;
   if ([desc.functionDescriptor isKindOfClass:[MTL4LibraryFunctionDescriptor class]]) {
      MTL4LibraryFunctionDescriptor *fn = (MTL4LibraryFunctionDescriptor *)desc.functionDescriptor;
      NSString *source = objc_getAssociatedObject(fn.library, &limen_metal4_library_source_key);
      if (source)
         key = limen_metal4_source_key([NSString stringWithFormat:@"%@:%@:%@:%lu",
            source, fn.name, desc.name, (unsigned long)desc.options]);
   }
   return limen_metal4_binary_keyed(compiler, desc, key, error);
}
