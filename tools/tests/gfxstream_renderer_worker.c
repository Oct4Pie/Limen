/* The process-proxy gate uses the same renderer API as Limen's virtio GPU. */
#include <virglrenderer.h>
#include <stdio.h>
#include <stdint.h>
#include <stdatomic.h>
#include <unistd.h>

static atomic_int signaled;
static void retire(void *cookie, uint32_t ctx, uint32_t ring, uint64_t fence) {
    (void)cookie;
    printf("context-fence=%u:%llu:%llu\n", ctx, (unsigned long long)ring, (unsigned long long)fence);
    atomic_store(&signaled, ctx == 7 && ring == 1 && fence == 123);
}
int main(void) {
    struct virgl_renderer_callbacks cb = {.version = 4, .write_context_fence = retire};
    int flags = VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_RENDER_SERVER |
                VIRGL_RENDERER_THREAD_SYNC | VIRGL_RENDERER_ASYNC_FENCE_CB |
                VIRGL_RENDERER_USE_EXTERNAL_BLOB | (1 << 16);
    int result = virgl_renderer_init(NULL, flags, &cb);
    printf("init=%d\n", result);
    if (result) return 1;
    uint32_t version = 0, size = 0;
    virgl_renderer_get_cap_set(3, &version, &size);
    printf("capset=3 version=%u size=%u\n", version, size);
    if (size != 112) return 2;
    result = virgl_renderer_context_create_with_flags(7, 3, 9, "limen-api");
    printf("context=%d\n", result);
    if (result) return 3;
    struct virgl_renderer_resource_create_blob_args args = {
        .res_handle = 11, .ctx_id = 7, .blob_mem = 2, .blob_flags = 1,
        .blob_id = 0, .size = 1064960,
    };
    result = virgl_renderer_resource_create_blob(&args);
    printf("ring-blob=%d\n", result);
    if (result) return 4;
    void *address = NULL;
    uint64_t length = 0;
    result = virgl_renderer_resource_map(11, &address, &length);
    printf("map=%d length=%llu\n", result, (unsigned long long)length);
    if (result || !address || length != args.size) return 5;
    ((unsigned char *)address)[length - 1] = 42;
    uint32_t asg_create[] = {0x1001, 11};
    result = virgl_renderer_submit_cmd(asg_create, 7, 2);
    printf("asg-create=%d\n", result);
    if (result) return 6;
    result = virgl_renderer_context_create_fence(7, 0, 1, 123);
    printf("fence=%d\n", result);
    for (int i = 0; i < 2000 && !atomic_load(&signaled); i++) usleep(1000);
    virgl_renderer_resource_unmap(11);
    virgl_renderer_resource_unref(11);
    virgl_renderer_context_destroy(7);
    virgl_renderer_cleanup(NULL);
    printf("teardown=complete fence-complete=%d\n", atomic_load(&signaled));
    return result || !atomic_load(&signaled);
}
