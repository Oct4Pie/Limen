/* Native process-boundary regression. The runner kills only this test's
 * doomed context worker; there is no VM or writable guest disk. */
#include "virglrenderer.h"
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

static void fence(void *cookie, uint32_t id) { (void)cookie; (void)id; }
static void context_fence(void *cookie, uint32_t ctx, uint32_t ring, uint64_t id)
{ (void)cookie; (void)ctx; (void)ring; (void)id; }

static int create_context(uint32_t id, const char *name, uint32_t name_len) {
    return virgl_renderer_context_create_with_flags(id, 4, name_len, name);
}

int main(void) {
    int cookie;
    struct virgl_renderer_callbacks callbacks = {
        .version = 4, .write_fence = fence, .write_context_fence = context_fence };
    const int flags =
        VIRGL_RENDERER_VENUS | VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_RENDER_SERVER;
    const char doomed[] = "asterion-worker-doomed";
    const char survivor[] = "asterion-worker-survivor";
    const char replacement[] = "asterion-worker-after-failure";

    if (virgl_renderer_init(&cookie, flags, &callbacks)) return 2;
    if (create_context(1, doomed, sizeof(doomed) - 1)) return 3;
    if (create_context(2, survivor, sizeof(survivor) - 1)) return 4;
    if (!virgl_renderer_is_render_server_alive()) return 5;

    puts("READY");
    fflush(stdout);
    if (getchar() == EOF) return 6;

    if (!virgl_renderer_is_render_server_alive()) return 7;

    /* The dead context must fail through its own command path instead of
     * poisoning the render-server control connection. */
    uint32_t command = 0;
    if (virgl_renderer_submit_cmd(&command, 1, 1) == 0) return 8;
    if (!virgl_renderer_is_render_server_alive()) return 9;

    /* Prove the server can still create another independent context after the
     * failure, while the pre-existing survivor worker remains owned by it. */
    if (create_context(3, replacement, sizeof(replacement) - 1)) return 10;
    puts("ISOLATED");
    fflush(stdout);
    if (getchar() == EOF) return 11;

    virgl_renderer_context_destroy(1);
    virgl_renderer_context_destroy(2);
    virgl_renderer_context_destroy(3);
    virgl_renderer_cleanup(&cookie);
    puts("DONE");
    return 0;
}
