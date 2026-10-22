#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv)
{
   if (argc != 2 || argv[1][0] != '/') return 2;
   const char *stall = getenv("LIMEN_KK_MSC_WORKER_TEST_STARTUP_TIMEOUT");
   if (stall && !strcmp(stall, "1")) {
      signal(SIGTERM, SIG_IGN);
      for (;;) pause();
   }
   void *driver = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
   if (!driver) {
      fprintf(stderr, "MSC worker driver load failed: %s\n", dlerror());
      return 2;
   }
   int (*run)(int, int) = dlsym(driver, "kk_msc_worker_run");
   if (!run) return 2;
   return run(3, 4);
}
