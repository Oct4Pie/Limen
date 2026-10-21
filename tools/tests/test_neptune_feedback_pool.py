#!/usr/bin/env python3
"""Compile the production feedback pool against small transport mocks."""
import argparse
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument("--source-dir", type=Path, required=True)
args = parser.parse_args()
source = args.source_dir.resolve() / "src/virtio/neptune/npt_shmem_pool.c"
harness = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <pthread.h>
#include <stdio.h>
#define NPT_COMMON_H
#define NPT_RENDERER_H
#define NPT_RING_H
struct npt_renderer { int unused; };
struct npt_renderer_shmem { unsigned refs; void *mmap_ptr; };
struct npt_ring { _Atomic uint32_t *head; };
typedef pthread_mutex_t mtx_t;
#define mtx_plain 0
static int mtx_init(mtx_t *m, int type) { (void)type; return pthread_mutex_init(m, NULL); }
#define mtx_lock pthread_mutex_lock
#define mtx_unlock pthread_mutex_unlock
#define mtx_destroy pthread_mutex_destroy
static unsigned creates, live;
#define npt_log(...) ((void)0)
static struct npt_renderer_shmem *npt_renderer_shmem_create(struct npt_renderer *r, size_t size) {
   (void)r;
   struct npt_renderer_shmem *s = calloc(1, sizeof(*s));
   assert(s); s->refs = 1; s->mmap_ptr = calloc(1, size);
   assert(s->mmap_ptr); creates++; live++; return s;
}
static struct npt_renderer_shmem *npt_renderer_shmem_ref(struct npt_renderer *r, struct npt_renderer_shmem *s) {
   (void)r; s->refs++; return s;
}
static void npt_renderer_shmem_unref(struct npt_renderer *r, struct npt_renderer_shmem *s) {
   (void)r; if (!--s->refs) { free(s->mmap_ptr); free(s); live--; }
}
PRODUCTION_SOURCE
int main(void) {
   struct npt_renderer renderer = {0};
   struct npt_shmem_pool pool;
   _Atomic uint32_t head = 0;
   struct npt_ring ring = { .head = &head };
   struct npt_renderer_shmem *slots[256]; size_t offsets[256];
   npt_shmem_pool_init(&pool, 16384);
   for (unsigned i = 0; i < 256; i++) {
      slots[i] = npt_shmem_pool_alloc_feedback(&renderer, &pool, 128, &offsets[i], NULL);
      assert(slots[i]); memset((char *)slots[i]->mmap_ptr + offsets[i], 0xff, 128);
   }
   assert(creates == 2);
   for (unsigned i = 0; i < 256; i++)
      npt_shmem_pool_recycle_feedback(&renderer, &pool, slots[i], offsets[i], 128, &ring, 64);
   size_t off; bool fresh;
   struct npt_renderer_shmem *s = npt_shmem_pool_alloc_feedback(&renderer, &pool, 128, &off, &fresh);
   assert(creates == 3 && pool.feedback_reused == 0 && fresh);
   npt_shmem_pool_recycle_feedback(&renderer, &pool, s, off, 128, &ring, 64);
   atomic_store(&head, 64);
   for (unsigned i = 0; i < 10000; i++) {
      s = npt_shmem_pool_alloc_feedback(&renderer, &pool, 128, &off, &fresh);
      assert(!fresh);
      for (unsigned j = 0; j < 128; j++) assert(!((unsigned char *)s->mmap_ptr)[off+j]);
      memset((char *)s->mmap_ptr + off, 0xff, 128);
      npt_shmem_pool_recycle_feedback(&renderer, &pool, s, off, 128, &ring, 64);
   }
   assert(creates == 3 && pool.feedback_reused == 10000);
   s = npt_shmem_pool_alloc_feedback(&renderer, &pool, 64, &off, &fresh);
   unsigned before = creates;
   npt_shmem_pool_recycle_feedback(&renderer, &pool, s, off, 64, &ring, 64);
   size_t fence_offset = off;
   struct npt_renderer_shmem *fence = s;
   s = npt_shmem_pool_alloc_feedback(&renderer, &pool, 64, &off, &fresh);
   assert(s == fence && off == fence_offset && !fresh && creates == before);
   npt_shmem_pool_recycle_feedback(&renderer, &pool, s, off, 64, &ring, 64);
   // Sequence wrap: 0xfffffff0 is complete once head reaches 0x10.
   pool.free_slots[1]->seqno = 0xfffffff0;
   atomic_store(&head, 0x10);
   s = npt_shmem_pool_alloc_feedback(&renderer, &pool, 64, &off, &fresh);
   assert(s == fence && !fresh);
   npt_shmem_pool_recycle_feedback(&renderer, &pool, s, off, 64, &ring, 0x10);
   npt_shmem_pool_fini(&renderer, &pool);
   assert(live == 0);
   puts("PASS 10000 slot reuses, retire-before-reuse, zeroing, query/fence bins, sequence wrap, teardown");
}
'''.replace("PRODUCTION_SOURCE", '#include "' + str(source) + '"')
with tempfile.TemporaryDirectory(prefix="limen-feedback-pool-") as directory:
    root = Path(directory)
    (root / "test.c").write_text(harness)
    subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pthread",
                    str(root / "test.c"), "-o", str(root / "test")], check=True)
    subprocess.run([str(root / "test")], check=True)
