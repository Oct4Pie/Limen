/* Native process-boundary regression. The runner kills only this test's
 * context worker; there is no VM or writable guest disk. */
#include "virglrenderer.h"
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>

static void fence(void *cookie, uint32_t id) { (void)cookie; (void)id; }
static void context_fence(void *cookie, uint32_t ctx, uint32_t ring, uint64_t id)
{ (void)cookie; (void)ctx; (void)ring; (void)id; }

int main(void) {
    int cookie;
    struct virgl_renderer_callbacks callbacks = {
        .version = 4, .write_fence = fence, .write_context_fence = context_fence };
    int flags = VIRGL_RENDERER_VENUS | VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_RENDER_SERVER;
    if (virgl_renderer_init(&cookie, flags, &callbacks)) return 2;
    const char name[] = "asterion-worker-liveness-test";
    if (virgl_renderer_context_create_with_flags(1, 4, sizeof(name) - 1, name)) return 3;
    if (!virgl_renderer_is_render_server_alive()) return 4;
    puts("READY");
    fflush(stdout);
    for (int i = 0; i < 500; ++i) {
        if (!virgl_renderer_is_render_server_alive()) {
            puts("worker death detected");
            virgl_renderer_cleanup(&cookie);
            return 0;
        }
        const struct timespec delay = { .tv_nsec = 10000000 };
        nanosleep(&delay, NULL);
    }
    fputs("worker death was not detected within five seconds\n", stderr);
    virgl_renderer_cleanup(&cookie);
    return 1;
}
