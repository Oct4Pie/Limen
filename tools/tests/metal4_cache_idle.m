/* CPU-only scheduling checks; the real serializer is covered by GPU fixtures. */
#include "limen_metal4_cache.h"
#include <assert.h>

@interface BlockingCache : LimenMetal4Cache {
@public
   NSCondition *control;
   unsigned saves;
   BOOL allowSave;
   double saveStarted;
}
@end
@implementation BlockingCache
- (id)init
{
   if (!(self = [super init])) return nil;
   gate = [[NSCondition alloc] init];
   control = [[NSCondition alloc] init];
   serializer = (id)[[NSObject alloc] init];
   misses = 511;
   idleSeconds = 60;
   return self;
}
- (void)flushStorage
{
   [gate lock];
   assert(!active && flushing);
   BOOL dirty = misses != 0;
   [gate unlock];
   if (!dirty) return;
   [control lock];
   saves++;
   saveStarted = limen_metal4_clock();
   [control broadcast];
   while (!allowSave) [control wait];
   [control unlock];
   [gate lock];
   misses = 0;
   lastCheckpoint = limen_metal4_clock();
   [gate unlock];
}
- (void)dealloc { [control release]; [super dealloc]; }
@end

struct final_work { BlockingCache *cache; BOOL done; };
static void *finish_cache(void *opaque)
{
   struct final_work *work = opaque;
   @autoreleasepool {
      [work->cache flush];
      [work->cache->control lock];
      work->done = YES;
      [work->cache->control broadcast];
      [work->cache->control unlock];
   }
   return NULL;
}

int main(void)
{
   @autoreleasepool {
      BlockingCache *cache = [[[BlockingCache alloc] init] autorelease];
      [cache begin];
      double started = limen_metal4_clock();
      [cache end:YES];
      assert(limen_metal4_clock()-started < 0.25);
      [cache->gate lock];
      assert(cache->checkpoint && cache->checkpointWorkerRunning && !cache->flushing);
      [cache->gate unlock];
      [cache begin];
      [cache->gate lock];
      cache->idleSeconds = 0;
      [cache->gate broadcast];
      assert(cache->active == 1 && !cache->flushing);
      [cache->gate unlock];
      [cache end:NO];
      [cache->control lock];
      NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:5];
      while (!cache->saves) assert([cache->control waitUntilDate:deadline]);
      assert(cache->saves == 1);
      [cache->control unlock];
      struct final_work work = {cache, NO};
      pthread_t final;
      assert(!pthread_create(&final, NULL, finish_cache, &work));
      [cache->gate lock];
      while (!cache->finalizing) assert([cache->gate waitUntilDate:deadline]);
      assert(cache->flushing && !cache->active);
      [cache->gate unlock];
      [cache->control lock];
      assert(!work.done);
      cache->allowSave = YES;
      [cache->control broadcast];
      [cache->control unlock];
      assert(!pthread_join(final, NULL));
      assert(work.done && cache->saves == 1 && !cache->checkpointWorkerRunning);

      BlockingCache *cancel = [[[BlockingCache alloc] init] autorelease];
      cancel->allowSave = YES;
      [cancel begin]; [cancel end:YES];
      started = limen_metal4_clock();
      [cancel flush];
      assert(limen_metal4_clock()-started < 0.25);
      assert(cancel->saves == 1 && !cancel->checkpointWorkerRunning && !cancel->checkpoint);

      BlockingCache *debounce = [[[BlockingCache alloc] init] autorelease];
      debounce->allowSave = YES;
      debounce->idleSeconds = 0.05;
      [debounce begin]; [debounce end:YES];
      usleep(20000);
      [debounce begin]; [debounce end:NO];
      double latest = limen_metal4_clock();
      [debounce->control lock];
      while (!debounce->saves) assert([debounce->control waitUntilDate:deadline]);
      assert(debounce->saveStarted-latest >= 0.045);
      [debounce->control unlock];
      [debounce flush];
      puts("METAL4_IDLE_PASS:request-never-saves=1:active-create-exclusion=1:debounce=1:final-joins=1:final-cancels-idle=1");
   }
}
