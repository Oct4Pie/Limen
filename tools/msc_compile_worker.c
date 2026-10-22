#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
   if (argc != 2 || argv[1][0] != '/') return 2;
   void *driver = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
   if (!driver) {
      fprintf(stderr, "MSC worker driver load failed: %s\n", dlerror());
      return 2;
   }
   int (*run)(int, int) = dlsym(driver, "kk_msc_worker_run");
   if (!run) return 2;
   return run(3, 4);
}
