/* CPU-only concurrency control for the production cache; no GPU is created. */
#include "limen_metal4_cache.h"
#include <assert.h>
#include <pthread.h>

@interface FakeCompiler : NSObject {
@public
   NSLock *lock;
   NSUInteger calls;
   BOOL failNext;
}
- (id)newBinaryFunctionWithDescriptor:(id)descriptor compilerTaskOptions:(id)options error:(NSError **)error;
@end

@interface FakeSerializer : NSObject {
@public
   unsigned calls;
}
- (BOOL)serializeAsArchiveAndFlushToURL:(NSURL *)url error:(NSError **)error;
@end
@implementation FakeSerializer
- (BOOL)serializeAsArchiveAndFlushToURL:(NSURL *)url error:(NSError **)error
{
   (void)url; (void)error;
   calls++;
   return NO;
}
@end

@implementation FakeCompiler
- (id)init
{
   if ((self = [super init])) lock = [[NSLock alloc] init];
   return self;
}
- (id)newBinaryFunctionWithDescriptor:(id)descriptor compilerTaskOptions:(id)options error:(NSError **)error
{
   (void)descriptor; (void)options; (void)error;
   [lock lock]; calls++;
   BOOL fail = failNext; failNext = NO;
   [lock unlock];
   usleep(100);
   return fail ? nil : [[NSObject alloc] init];
}
- (void)dealloc { [lock release]; [super dealloc]; }
@end

static void *request_functions(void *opaque)
{
   @autoreleasepool {
      for (unsigned i = 0; i < 2048; i++) {
         NSString *key = [NSString stringWithFormat:@"%064u", i];
         id function = limen_metal4_binary_keyed((id)opaque, nil, key, NULL);
         assert(function); [function release];
      }
   }
   return NULL;
}

int main(void)
{
   @autoreleasepool {
      assert([limen_metal4_source_key(@"abc") isEqualToString:@"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"]);
      FakeCompiler *compiler = [[[FakeCompiler alloc] init] autorelease];
      LimenMetal4Cache *cache = [[[LimenMetal4Cache alloc] init] autorelease];
      cache->gate = [[NSCondition alloc] init];
      cache->binaryFunctions = [[NSCache alloc] init];
      assert(cache->binaryFunctions.countLimit == 0);
      cache->pendingFunctions = [[NSMutableSet alloc] init];
      cache->pendingBodyKeys = [[NSMutableSet alloc] init];
      cache->timing = getenv("LIMEN_KK_CACHE_TIMING") != NULL;
      cache->requestLogging = getenv("LIMEN_KK_CACHE_LOG") != NULL;
      objc_setAssociatedObject(compiler, &limen_metal4_cache_key, cache, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
      compiler->failNext = YES;
      assert(!limen_metal4_binary_keyed((id)compiler, nil, @"failure-retry", NULL));
      assert(cache->pendingFunctions.count == 0 && cache->active == 0);
      id retried = limen_metal4_binary_keyed((id)compiler, nil, @"failure-retry", NULL);
      assert(retried); [retried release];
      pthread_t threads[16];
      for (unsigned i = 0; i < 16; i++) assert(!pthread_create(&threads[i], NULL, request_functions, compiler));
      for (unsigned i = 0; i < 16; i++) assert(!pthread_join(threads[i], NULL));
      assert(compiler->calls == 2050);
      request_functions(compiler);
      assert(compiler->calls == 2050 && cache->misses == 2049);
      cache->checkpoint = cache->flushing = YES;
      id ready = limen_metal4_binary_keyed((id)compiler, nil, @"failure-retry", NULL);
      assert(ready && cache->active == 0);
      [ready release];
      cache->checkpoint = cache->flushing = NO;
      assert(cache->pendingFunctions.count == 0 && cache->active == 0);
      char temporary[] = "/tmp/limen-metal-checkpoint-XXXXXX";
      assert(mkdtemp(temporary));
      LimenMetal4Cache *blocked = [[[LimenMetal4Cache alloc] init] autorelease];
      blocked->directory = [[NSString stringWithUTF8String:temporary] retain];
      FakeSerializer *serializer = [[FakeSerializer alloc] init];
      blocked->serializer = (id)serializer;
      blocked->misses = 512; blocked->flushing = YES;
      NSString *path = [blocked->directory stringByAppendingPathComponent:@".lock"];
      int held = open(path.fileSystemRepresentation, O_CREAT|O_RDWR|O_CLOEXEC, 0600);
      assert(held >= 0 && !flock(held, LOCK_EX));
      double started = limen_metal4_clock();
      [blocked flush];
      assert(limen_metal4_clock()-started < 0.5);
      assert(blocked->misses == 512 && serializer->calls == 0);
      close(held);
      blocked->flushing = NO;
      [blocked flush];
      assert(serializer->calls == 1 && blocked->misses == 0);
      blocked->gate = [[NSCondition alloc] init];
      blocked->pendingUses = [[NSMutableDictionary alloc] init];
      blocked->diskBudget = 300;
      for (unsigned i = 0; i < 300; i++) {
         NSString *name = [NSString stringWithFormat:@"%04u.metalarc", i];
         [@"x" writeToFile:[blocked->directory stringByAppendingPathComponent:name]
              atomically:YES encoding:NSUTF8StringEncoding error:NULL];
      }
      NSString *hot = [blocked->directory stringByAppendingPathComponent:@"0000.metalarc"];
      [blocked touchPath:hot];
      [blocked flush];
      assert(limen_metal4_archive_names(blocked->directory).count == 300);
      blocked->diskBudget = 2;
      [blocked touchPath:hot];
      [blocked flush];
      assert(limen_metal4_archive_names(blocked->directory).count == 2);
      assert([[NSFileManager defaultManager] fileExistsAtPath:hot]);
      assert(![[NSFileManager defaultManager] fileExistsAtPath:
         [blocked->directory stringByAppendingPathComponent:@"0001.metalarc"]]);
      [[NSFileManager defaultManager] removeItemAtPath:blocked->directory error:NULL];
      puts("METAL4_SINGLEFLIGHT_PASS:threads=16:unique=2048:requests=34816:compiles=2048:retry=1");
      puts("METAL4_CHECKPOINT_LOCK_PASS:periodic-deferred=1:serializer-preserved=1:final-attempt=1");
      puts("METAL4_BUDGET_PASS:segments=300:count-cap=0:hit-lru=1:byte-budget=1");
   }
}
