/* SPDX-License-Identifier: MIT. */
#ifndef LIMEN_HOST_COMPILATION_POLICY_H
#define LIMEN_HOST_COMPILATION_POLICY_H

#include "limen_compilation_policy.h"

/* Per-app preparation must not enable a backend API disabled by the host
 * catalogue. Keep its original ceiling when a context applies policy twice.
 * Pipeline futures still schedule synchronous Metal calls on their workers. */
static bool
limen_apply_host_compilation_policy(const char *name)
{
   static int metal_async_allowed = -1;
   if (metal_async_allowed < 0) {
      const char *mode = getenv("LIMEN_KK_METAL_ASYNC");
      metal_async_allowed = mode && !strcmp(mode, "1");
   }
   if (!limen_apply_compilation_policy(name)) return false;
   if (!metal_async_allowed) setenv("LIMEN_KK_METAL_ASYNC", "0", 1);
   const char *effective = getenv("LIMEN_KK_METAL_ASYNC");
   fprintf(stderr, "LIMEN_COMPILATION_BACKEND:metal_async=%s ceiling=%d\n",
           effective ? effective : "0", metal_async_allowed);
   return true;
}
#endif
