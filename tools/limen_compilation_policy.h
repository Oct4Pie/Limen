/* SPDX-License-Identifier: MIT
 * Data-only, per-instance policy bridge. Venus publishes the actual Vulkan
 * application name before the host creates its instance. Each isolated vkr
 * context process applies the policy before any driver options are cached.
 * Only named booleans/enums are accepted; guest text is never an environment map.
 */
#ifndef LIMEN_COMPILATION_POLICY_H
#define LIMEN_COMPILATION_POLICY_H
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static uint64_t
limen_compilation_name_key(const char *name)
{
   uint64_t hash = 14695981039346656037ull;
   for (const unsigned char *p = (const unsigned char *)name; *p; p++)
      hash = (hash ^ *p) * 1099511628211ull;
   return hash;
}

#ifdef LIMEN_COMPILATION_POLICY_GUEST
static bool
limen_publish_compilation_policy(const char *name)
{
   const char *fast = getenv("LIMEN_FASTER_SHADER_PREPARATION");
   const char *directory = getenv("VN_LIMEN_COMPILATION_POLICY_DIR");
   if (!directory) directory = "/mnt/mac/Shared/LimenLogs/compilation-policies";
   if (mkdir(directory, 0700) && errno != EEXIST)
      return !fast; /* An explicit per-app choice must not fail silently. */
   const char *mode = getenv("LIMEN_COLD_DRAW_MODE");
   unsigned draw = !mode || !strcmp(mode, "skip-until-ready") ? 1 :
                   !strcmp(mode, "bounded") ? 2 : 0;
   const char *wait = getenv("LIMEN_COLD_DRAW_WAIT_MS");
   const char *frames = getenv("LIMEN_COLD_DRAW_MIN_FRAMES");
   const char *occlusion = getenv("LIMEN_COLD_DRAW_SKIP_OCCLUSION");
   const char *trace = getenv("VN_LIMEN_COMPUTE_TRACE");
   const char *background = getenv("LIMEN_BACKGROUND_SHADER_MODE");
   unsigned gpl = background && !strcmp(background, "on") ? 1 :
                  background && !strcmp(background, "auto") ? 2 : 0;
   const char *prewarm = getenv("LIMEN_FOSSILIZE_PREWARM");
   bool replay = prewarm && !strcmp(prewarm, "2");
   char path[512], temporary[512];
   snprintf(path, sizeof(path), "%s/%016" PRIx64 ".policy", directory,
            limen_compilation_name_key(name));
   snprintf(temporary, sizeof(temporary), "%s/.policy-XXXXXX", directory);
   int fd = mkstemp(temporary);
   if (fd < 0) return false;
   FILE *file = fdopen(fd, "w");
   if (!file) { close(fd); unlink(temporary); return false; }
   int written = fprintf(file, "limen-compile-v%u %u %u %u %u %u %u %u",
      replay ? 3 : 2,
      !fast || !strcmp(fast, "1"), draw, wait ? (unsigned)atoi(wait) : 10,
      frames && !strcmp(frames, "2") ? 2 : 0,
      occlusion && !strcmp(occlusion, "1"), trace && !strcmp(trace, "1"), gpl);
   if (replay && fprintf(file, " 1") < 0) written = -1;
   if (fputc('\n', file) == EOF) written = -1;
   bool ok = written > 0 && !ferror(file);
   if (fclose(file)) ok = false;
   if (ok) ok = rename(temporary, path) == 0;
   if (!ok) unlink(temporary);
   return ok;
}
#else
static void
limen_policy_cache_arm(const char *variable, const char *arm)
{
   static const char *names[] = {"MESA_SHADER_CACHE_DIR", "LIMEN_KK_METAL_CACHE_DIR",
                                "LIMEN_VKR_CACHE_DIR", "XDG_CACHE_HOME"};
   static char *roots[4];
   static bool initialized[4];
   unsigned slot = 0;
   while (slot < 4 && strcmp(variable, names[slot])) slot++;
   if (slot == 4) return;
   if (!initialized[slot]) {
      const char *initial = getenv(variable);
      roots[slot] = initial ? strdup(initial) : NULL;
      initialized[slot] = true;
   }
   const char *root = roots[slot];
   if (!root || !*root || !strcmp(root, "0")) return;
   char path[4096];
   int count = snprintf(path, sizeof(path), "%s/%s", root, arm);
   if (count > 0 && count < (int)sizeof(path)) setenv(variable, path, 1);
}

static bool
limen_apply_compilation_policy(const char *name)
{
   const char *directory = getenv("LIMEN_VKR_COMPILATION_POLICY_DIR");
   if (!directory || !*directory) return true;
   setenv("LIMEN_KK_PREWARM_REPLAY", "0", 1);
   char path[4096];
   int count = snprintf(path, sizeof(path), "%s/%016" PRIx64 ".policy", directory,
                        limen_compilation_name_key(name));
   if (count <= 0 || count >= (int)sizeof(path)) return false;
   int fd = open(path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
   if (fd < 0 && errno == ENOENT) {
      fprintf(stderr, "LIMEN_COMPILATION_POLICY:source=catalogue application=%s\n", name);
      return true;
   }
   struct stat st;
   if (fd < 0) return false;
   if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size > 256 ||
       st.st_nlink != 1 || (st.st_mode & 077)) { close(fd); return false; }
   FILE *file = fdopen(fd, "r");
   if (!file) { close(fd); return false; }
   unsigned version, fast, draw, wait, frames, occlusion, trace, gpl, replay = 0;
   char extra;
   int parsed = fscanf(file, "limen-compile-v%u %u %u %u %u %u %u %u",
                        &version, &fast, &draw, &wait, &frames, &occlusion, &trace, &gpl);
   bool valid = parsed == 8 && (version == 2 || version == 3);
   if (valid && version == 3) valid = fscanf(file, " %u", &replay) == 1 && replay == 1;
   if (valid) valid = fscanf(file, " %c", &extra) == EOF;
   fclose(file);
   if (!valid || fast > 1 || draw > 2 || wait > 100 ||
       (frames != 0 && frames != 2) || occlusion > 1 || trace > 1 || gpl > 2) return false;
   const char *faster_options[] = { "LIMEN_KK_PIPELINE_FUTURES", "LIMEN_KK_COMPILE_QOS",
      "LIMEN_KK_MSC_WARM_WORKERS", "LIMEN_KK_MSC_PRUNE", "LIMEN_KK_MSC_OBSERVED",
      "LIMEN_KK_METAL_ASYNC", "LIMEN_KK_MAXIMIZE_COMPILATION" };
   for (unsigned i = 0; i < sizeof(faster_options)/sizeof(faster_options[0]); i++)
      setenv(faster_options[i], fast ? "1" : "0", 1);
   setenv("LIMEN_KK_DRAW_SKIP", draw == 1 ? "skip-until-ready" : draw == 2 ? "bounded" : "off", 1);
   char number[16]; snprintf(number, sizeof(number), "%u", wait);
   setenv("LIMEN_KK_DRAW_SKIP_WAIT_MS", number, 1);
   setenv("LIMEN_KK_DRAW_SKIP_MIN_FRAMES", frames ? "2" : "0", 1);
   setenv("LIMEN_KK_DRAW_SKIP_OCCLUSION", occlusion ? "1" : "0", 1);
   setenv("LIMEN_VKR_COMPUTE_TRACE", trace ? "1" : "0", 1);
   setenv("LIMEN_KK_GPL", gpl ? "1" : "0", 1);
   setenv("LIMEN_KK_APP_POLICY_APPLIED", "1", 1);
   setenv("LIMEN_KK_PREWARM_REPLAY", replay ? "1" : "0", 1);
   char arm[128];
   snprintf(arm, sizeof(arm), "app-%016" PRIx64 "-fast-%u-draw-%u-gpl-%u",
            limen_compilation_name_key(name), fast, draw, gpl);
   limen_policy_cache_arm("MESA_SHADER_CACHE_DIR", arm);
   limen_policy_cache_arm("LIMEN_KK_METAL_CACHE_DIR", arm);
   limen_policy_cache_arm("LIMEN_VKR_CACHE_DIR", arm);
   limen_policy_cache_arm("XDG_CACHE_HOME", arm);
   fprintf(stderr, "LIMEN_COMPILATION_POLICY:source=app application=%s faster=%u draw=%u wait_ms=%u frames=%u occlusion=%u gpl=%u prewarm=%u cache_arm=%s\n",
           name, fast, draw, wait, frames, occlusion, gpl, replay, arm);
   return true;
}
#endif
#endif
