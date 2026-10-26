/* SPDX-License-Identifier: MIT */
#ifndef LIMEN_KK_PIPELINE_FUTURE_H
#define LIMEN_KK_PIPELINE_FUTURE_H

#include <assert.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>

enum kk_future_state { KK_FUTURE_QUEUED, KK_FUTURE_RUNNING, KK_FUTURE_DONE };
struct kk_future;
struct kk_future_pool {
   pthread_mutex_t mutex;
   pthread_cond_t changed;
   pthread_t workers[16];
   unsigned worker_count;
   unsigned pending;
   int32_t first_error;
   bool stopping;
   struct kk_future *head, *tail;
   struct kk_future *buckets[256];
};
struct kk_future {
   struct kk_future_pool *pool;
   struct kk_future *queue_next, *hash_next;
   uint8_t key[32];
   bool keyed;
   unsigned refs;
   enum kk_future_state state;
   int32_t result;
   unsigned published;
   unsigned urgent;
   void *data;
   int32_t (*run)(void *);
   void (*destroy)(void *);
};

static void
kk_future_unlink_queue(struct kk_future_pool *pool, struct kk_future *job)
{
   struct kk_future **link = &pool->head, *previous = NULL;
   while (*link && *link != job) {
      previous = *link;
      link = &(*link)->queue_next;
   }
   assert(*link == job);
   *link = job->queue_next;
   if (pool->tail == job)
      pool->tail = previous;
   job->queue_next = NULL;
}

static void
kk_future_unref(struct kk_future *job)
{
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   assert(job->refs);
   --job->refs;
   if (job->refs == 1 && job->state == KK_FUTURE_QUEUED) {
      kk_future_unlink_queue(pool, job);
      --job->refs;
      --pool->pending;
      pthread_cond_broadcast(&pool->changed);
   }
   bool release = job->refs == 0;
   if (release && job->keyed) {
      struct kk_future **link = &pool->buckets[job->key[0]];
      while (*link != job) {
         assert(*link);
         link = &(*link)->hash_next;
      }
      *link = job->hash_next;
   }
   pthread_mutex_unlock(&pool->mutex);
   if (release) {
      job->destroy(job->data);
      free(job);
   }
}

static void
kk_future_ref(struct kk_future *job)
{
   pthread_mutex_lock(&job->pool->mutex);
   assert(job->refs);
   ++job->refs;
   pthread_mutex_unlock(&job->pool->mutex);
}

static void
kk_future_execute(struct kk_future *job)
{
   int32_t result = job->run(job->data);
   pthread_mutex_lock(&job->pool->mutex);
   job->result = result;
   job->state = KK_FUTURE_DONE;
   --job->pool->pending;
   if (result < 0 && !job->pool->first_error)
      job->pool->first_error = result;
   __atomic_store_n(&job->published, 1, __ATOMIC_RELEASE);
   pthread_cond_broadcast(&job->pool->changed);
   pthread_mutex_unlock(&job->pool->mutex);
   kk_future_unref(job);
}

static void *
kk_future_worker(void *data)
{
   struct kk_future_pool *pool = data;
   pthread_mutex_lock(&pool->mutex);
   for (;;) {
      while (!pool->head && !pool->stopping)
         pthread_cond_wait(&pool->changed, &pool->mutex);
      if (!pool->head && pool->stopping)
         break;
      struct kk_future *job = pool->head;
      kk_future_unlink_queue(pool, job);
      job->state = KK_FUTURE_RUNNING;
      pthread_mutex_unlock(&pool->mutex);
      kk_future_execute(job);
      pthread_mutex_lock(&pool->mutex);
   }
   pthread_mutex_unlock(&pool->mutex);
   return NULL;
}

static bool
kk_future_pool_init(struct kk_future_pool *pool, unsigned count)
{
   memset(pool, 0, sizeof(*pool));
   if (!count || count > 16 || pthread_mutex_init(&pool->mutex, NULL))
      return false;
   if (pthread_cond_init(&pool->changed, NULL)) {
      pthread_mutex_destroy(&pool->mutex);
      return false;
   }
   for (; pool->worker_count < count; ++pool->worker_count) {
      if (pthread_create(&pool->workers[pool->worker_count], NULL,
                         kk_future_worker, pool)) {
         pthread_mutex_lock(&pool->mutex);
         pool->stopping = true;
         pthread_cond_broadcast(&pool->changed);
         pthread_mutex_unlock(&pool->mutex);
         for (unsigned i = 0; i < pool->worker_count; ++i)
            pthread_join(pool->workers[i], NULL);
         pthread_cond_destroy(&pool->changed);
         pthread_mutex_destroy(&pool->mutex);
         return false;
      }
   }
   return true;
}

static struct kk_future *
kk_future_submit(struct kk_future_pool *pool, const uint8_t *key, void *data,
                  int32_t (*run)(void *), void (*destroy)(void *))
{
   struct kk_future *job = calloc(1, sizeof(*job));
   if (!job) {
      destroy(data);
      return NULL;
   }
   job->pool = pool;
   job->data = data;
   job->run = run;
   job->destroy = destroy;
   job->refs = 2;
   job->state = KK_FUTURE_QUEUED;
   pthread_mutex_lock(&pool->mutex);
   if (pool->stopping) {
      pthread_mutex_unlock(&pool->mutex);
      destroy(data);
      free(job);
      return NULL;
   }
   if (key) {
      for (struct kk_future *old = pool->buckets[key[0]]; old; old = old->hash_next) {
         if (!memcmp(old->key, key, 32)) {
            ++old->refs;
            pthread_mutex_unlock(&pool->mutex);
            destroy(data);
            free(job);
            return old;
         }
      }
      memcpy(job->key, key, 32);
      job->keyed = true;
      job->hash_next = pool->buckets[key[0]];
      pool->buckets[key[0]] = job;
   }
   if (pool->tail)
      pool->tail->queue_next = job;
   else
      pool->head = job;
   pool->tail = job;
   ++pool->pending;
   pthread_cond_signal(&pool->changed);
   pthread_mutex_unlock(&pool->mutex);
   return job;
}

static bool
kk_future_ready_result(struct kk_future *job, int32_t *result)
{
   if (!__atomic_load_n(&job->published, __ATOMIC_ACQUIRE))
      return false;
   *result = job->result;
   return true;
}

static void kk_future_prioritize(struct kk_future *job);

static int32_t
kk_future_wait(struct kk_future *job, bool promote)
{
   kk_future_prioritize(job);
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   if (promote && job->state == KK_FUTURE_QUEUED) {
      kk_future_unlink_queue(pool, job);
      job->state = KK_FUTURE_RUNNING;
      pthread_mutex_unlock(&pool->mutex);
      kk_future_execute(job);
      pthread_mutex_lock(&pool->mutex);
   }
   while (job->state != KK_FUTURE_DONE)
      pthread_cond_wait(&pool->changed, &pool->mutex);
   int32_t result = job->result;
   pthread_mutex_unlock(&pool->mutex);
   return result;
}

/* Urgent jobs stay on the worker pool. Never execute a queued compile on a
 * bounded-wait caller: doing so would turn its time limit into an unbounded
 * compiler call. The legacy inline-promotion option remains separate. */
static void
kk_future_prioritize(struct kk_future *job)
{
   struct kk_future_pool *pool = job->pool;
   __atomic_store_n(&job->urgent, 1, __ATOMIC_RELEASE);
   pthread_mutex_lock(&pool->mutex);
   if (job->state == KK_FUTURE_QUEUED && pool->head != job) {
      kk_future_unlink_queue(pool, job);
      job->queue_next = pool->head;
      pool->head = job;
      if (!pool->tail)
         pool->tail = job;
      pthread_cond_signal(&pool->changed);
   }
   pthread_mutex_unlock(&pool->mutex);
}

/* Absolute CLOCK_REALTIME deadline, shared across all stages in one draw.
 * published result is checked even at timeout, including failed compiles. */
static bool
kk_future_wait_until(struct kk_future *job, const struct timespec *deadline,
                     int32_t *result)
{
   struct kk_future_pool *pool = job->pool;
   pthread_mutex_lock(&pool->mutex);
   while (job->state != KK_FUTURE_DONE) {
      int status = pthread_cond_timedwait(&pool->changed, &pool->mutex, deadline);
      if (status == ETIMEDOUT)
         break;
      assert(status == 0);
   }
   bool ready = job->state == KK_FUTURE_DONE;
   if (ready)
      *result = job->result;
   pthread_mutex_unlock(&pool->mutex);
   return ready;
}

static int32_t
kk_future_pool_drain(struct kk_future_pool *pool)
{
   pthread_mutex_lock(&pool->mutex);
   while (pool->pending)
      pthread_cond_wait(&pool->changed, &pool->mutex);
   int32_t result = pool->first_error;
   pthread_mutex_unlock(&pool->mutex);
   return result;
}

static void
kk_future_pool_finish(struct kk_future_pool *pool)
{
   pthread_mutex_lock(&pool->mutex);
   pool->stopping = true;
   pthread_cond_broadcast(&pool->changed);
   pthread_mutex_unlock(&pool->mutex);
   for (unsigned i = 0; i < pool->worker_count; ++i)
      pthread_join(pool->workers[i], NULL);
   assert(!pool->head);
   for (unsigned i = 0; i < 256; ++i)
      assert(!pool->buckets[i]);
   pthread_cond_destroy(&pool->changed);
   pthread_mutex_destroy(&pool->mutex);
}
#endif
