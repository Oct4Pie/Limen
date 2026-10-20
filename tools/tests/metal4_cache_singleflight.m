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
      FakeCompiler *compiler = [[[FakeCompiler alloc] init] autorelease];
      LimenMetal4Cache *cache = [[[LimenMetal4Cache alloc] init] autorelease];
      cache->gate = [[NSCondition alloc] init];
      cache->binaryFunctions = [[NSCache alloc] init];
      cache->binaryFunctions.countLimit = 8192;
      cache->pendingFunctions = [[NSMutableSet alloc] init];
      cache->pendingBodyKeys = [[NSMutableSet alloc] init];
      cache->timing = getenv("LIMEN_KK_CACHE_TIMING") != NULL;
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
      assert(cache->pendingFunctions.count == 0 && cache->active == 0);
      puts("METAL4_SINGLEFLIGHT_PASS:threads=16:unique=2048:requests=34816:compiles=2048:retry=1");
   }
}
