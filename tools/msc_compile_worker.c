#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv)
{
   if (argc != 2 || argv[1][0] != '/') return 2;
   const char *logs = getenv("LIMEN_KK_MSC_WORKER_TEST_LOG_DIR");
   if (logs) {
      if (logs[0] != '/' || !strstr(logs, "/build/results/")) return 2;
      char path[PATH_MAX];
      int length = snprintf(path, sizeof(path), "%s/worker-%d.stderr", logs, getpid());
      if (length < 0 || (size_t)length >= sizeof(path)) return 2;
      int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
      if (fd < 0) return 2;
      if (dup2(fd, STDERR_FILENO) < 0) { close(fd); return 2; }
      if (fd != STDERR_FILENO) close(fd);
   }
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
