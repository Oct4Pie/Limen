/* The process-proxy gate uses the same renderer API as Limen's virtio GPU. */
#include <virglrenderer.h>
#include <stdio.h>
#include <stdint.h>
#include <stdatomic.h>
#include <unistd.h>
#include <stdlib.h>
#include <signal.h>
#include <sys/wait.h>
#include <fcntl.h>

static atomic_int signaled;
static atomic_int receiver_signaled;
static atomic_uint completed;
static atomic_int gpu_release;
static atomic_int gpu_cancelled;
static void cancelled(void *cookie, uint32_t ctx, uint32_t ring, uint64_t fence) {
    (void)cookie;
    printf("context-fence-cancelled=%u:%u:%llu\n", ctx, ring, (unsigned long long)fence);
    if (ctx == 9 && ring == 0 && fence == 350) atomic_store(&gpu_cancelled, 1);
}
static void retire(void *cookie, uint32_t ctx, uint32_t ring, uint64_t fence) {
    (void)cookie;
    if (ring == 1) atomic_store(&completed, (unsigned)fence);
    if (ctx == 9 && ring == 0 && fence == 350) atomic_store(&gpu_release, 1);
    printf("context-fence=%u:%llu:%llu\n", ctx, (unsigned long long)ring, (unsigned long long)fence);
    if (ctx == 7 && ring == 1 && fence == 123) atomic_store(&signaled, 1);
    if (ctx == 8 && ring == 1 && fence == 124) atomic_store(&receiver_signaled, 1);
}
static int probe(unsigned ctx, unsigned op, unsigned res, unsigned cb, unsigned fence) {
    uint32_t command[] = {0x4c494d50, op, res, cb};
    if (virgl_renderer_submit_cmd(command, ctx, 4)) return 1;
    if (virgl_renderer_context_create_fence(ctx, 0, 1, fence)) return 2;
    for (int i = 0; i < 10000 && atomic_load(&completed) != fence; i++) usleep(1000);
    return atomic_load(&completed) != fence;
}
static int metal_read(int fd, const char *metal) {
    pid_t child = fork();
    if (child == 0) {
        char descriptor[32], metadata[4096];
        snprintf(descriptor, sizeof(descriptor), "%d", fd);
        snprintf(metadata, sizeof(metadata), "%s/metal-layout", getenv("LIMEN_NATIVE_PROBE_DIRECTORY"));
        fcntl(fd, F_SETFD, 0);
        execl(metal, metal, descriptor, metadata, NULL);
        _exit(41);
    }
    int status = 0;
    if (child < 0 || waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) {
        fprintf(stderr, "Metal consumer failed: wait-status=%d\n", status);
        return 42;
    }
    return 0;
}
int main(void) {
    struct virgl_renderer_callbacks cb = {.version = 5, .write_context_fence = retire,
        .write_context_fence_cancelled = cancelled};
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
    uint32_t color_create[] = {0xa003, 2, 1, 2 | (1u << 22), 16, 16, 1, 1, 0, 0, 0, 0, 27, 0};
    if (getenv("LIMEN_NATIVE_PROBE_ODD_EXTENT")) { color_create[4] = 17; color_create[5] = 7; }
    result = virgl_renderer_submit_cmd(color_create, 7, sizeof(color_create) / 4);
    printf("color-command=%d\n", result);
    if (result) return 7;
    struct virgl_renderer_resource_create_blob_args color = {
        .res_handle = 12, .ctx_id = 7, .blob_mem = 2, .blob_flags = 6,
        .blob_id = 27, .size = 16384,
    };
    result = virgl_renderer_resource_create_blob(&color);
    printf("color-blob=%d\n", result);
    if (result) return 8;
    if (virgl_renderer_context_create_with_flags(9, 3, 6, "writer")) return 20;
    virgl_renderer_ctx_attach_resource(9, 12);
    if (probe(9, 0, 12, 12, 101)) return 20;
    if (probe(9, 6, 12, 12, 102)) return 21;
    if (virgl_renderer_context_create_fence(9, 0, 0, 350)) return 36;
    usleep(200000);
    if (atomic_load(&gpu_release)) return 37;
    printf("normal-GPU-release=held-after-context-ack\n");
    const char *cancel_mode = getenv("LIMEN_NATIVE_RELEASE_CANCEL");
    if (cancel_mode) {
        if (cancel_mode[0] == 'c') {
            uint32_t pending[] = {0x4c494d50, 5, 12, 12};
            if (virgl_renderer_submit_cmd(pending, 9, 4)) return 47;
            char marker[4096];
            snprintf(marker, sizeof(marker), "%s/pending-9", getenv("LIMEN_NATIVE_PROBE_DIRECTORY"));
            int worker = 0;
            for (int i = 0; i < 10000 && !worker; ++i) {
                FILE *file = fopen(marker, "r");
                if (file) { if (fscanf(file, "%d", &worker) != 1) worker = 0; fclose(file); }
                if (!worker) usleep(1000);
            }
            if (worker <= 0 || kill(worker, SIGKILL)) return 48;
            for (int i = 0; i < 10000 && !atomic_load(&gpu_cancelled); ++i) usleep(1000);
            if (!atomic_load(&gpu_cancelled) || virgl_renderer_is_context_alive(9)) return 49;
        }
        virgl_renderer_context_destroy(9);
        if (atomic_load(&gpu_release) || !atomic_load(&gpu_cancelled)) return 50;
        /* An independent worker still executes and completes normal fences. */
        if (virgl_renderer_context_create_fence(7, 0, 1, 123)) return 51;
        for (int i = 0; i < 10000 && !atomic_load(&signaled); ++i) usleep(1000);
        if (!atomic_load(&signaled) || !virgl_renderer_is_render_server_alive()) return 52;
        virgl_renderer_context_destroy(7);
        virgl_renderer_resource_unref(12);
        virgl_renderer_resource_unmap(11);
        virgl_renderer_resource_unref(11);
        virgl_renderer_cleanup(NULL);
        printf("producer-cancel=%s cancelled=1 success=0 unrelated-complete=1\n", cancel_mode);
        return 0;
    }
    if (getenv("LIMEN_NATIVE_RELEASE_FAILURE")) {
        /* Never signal the semaphore. The strict export must fail its worker,
         * not report a successful GPU wait. Imports need a typed cancellation,
         * independently of ordinary guest-fence retirement on worker death. */
        for (int i = 0; i < 10000 && !atomic_load(&gpu_release) && !atomic_load(&gpu_cancelled); ++i) usleep(1000);
        (void)probe(9, 9, 12, 12, 111);
        if (!probe(9, 7, 12, 12, 109)) return 44;
        if (!virgl_renderer_is_render_server_alive()) return 45;
        virgl_renderer_context_destroy(9);
        printf("failed-worker-GPU-retirement=%d cancelled=%d\n", atomic_load(&gpu_release), atomic_load(&gpu_cancelled));
        virgl_renderer_context_destroy(7);
        virgl_renderer_resource_unref(12);
        virgl_renderer_resource_unmap(11);
        virgl_renderer_resource_unref(11);
        virgl_renderer_cleanup(NULL);
        printf("release-failure=contained no-consumer-submission\n");
        /* A positive acknowledgement for never-signalled work is a failing
         * dependency check, even if the context subsequently disconnects. */
        return atomic_load(&gpu_release) || !atomic_load(&gpu_cancelled) ? 46 : 0;
    }
    if (probe(9, 7, 12, 12, 109)) return 33;
    for (int i = 0; i < 10000 && !atomic_load(&gpu_release); ++i) usleep(1000);
    if (!atomic_load(&gpu_release)) return 38;
    printf("normal-GPU-release=complete-without-producer-CPU-wait\n");
    if (probe(9, 8, 12, 12, 110)) return 39;
    const char *metal = getenv("LIMEN_NATIVE_METAL_CONSUMER");
    int metal_fd = -1;
    if (metal) {
        uint32_t type = 0;
        if (virgl_renderer_resource_export_blob(12, &type, &metal_fd) || metal_fd < 0) return 40;
        if (metal_read(metal_fd, metal)) return 42;
    }
    result = virgl_renderer_context_create_with_flags(8, 3, 8, "receiver");
    printf("receiver-context=%d\n", result);
    if (result) return 11;
    virgl_renderer_ctx_attach_resource(8, 12);
    for (unsigned mismatch = 0; mismatch < 10; ++mismatch) {
        if (probe(8, 4, 12, mismatch, 200 + mismatch)) return 27;
    }
    if (probe(8, 0, 12, 12, 103)) return 22;
    if (probe(8, 2, 12, 12, 104)) return 23;
    if (virgl_renderer_context_create_with_flags(10, 3, 7, "pending")) return 28;
    virgl_renderer_ctx_attach_resource(10, 12);
    uint32_t pending[] = {0x4c494d50, 5, 12, 12};
    if (virgl_renderer_submit_cmd(pending, 10, 4)) return 29;
    const char *directory = getenv("LIMEN_NATIVE_PROBE_DIRECTORY");
    if (!directory) return 30;
    char marker[4096];
    snprintf(marker, sizeof(marker), "%s/pending-10", directory);
    int worker = 0;
    for (int i = 0; i < 10000 && !worker; ++i) {
        FILE *file = fopen(marker, "r");
        if (file) { if (fscanf(file, "%d", &worker) != 1) worker = 0; fclose(file); }
        if (!worker) usleep(1000);
    }
    if (worker <= 0 || kill(worker, SIGKILL)) return 31;
    virgl_renderer_context_destroy(10);
    unlink(marker);
    if (probe(8, 2, 12, 12, 108)) return 32;
    printf("pending-import-worker-death=contained\n");
    if (probe(9, 3, 12, 12, 105)) return 24;
    virgl_renderer_context_destroy(9);
    result = virgl_renderer_context_create_fence(7, 0, 1, 123);
    if (result) return 34;
    for (int i = 0; i < 2000 && !atomic_load(&signaled); i++) usleep(1000);
    if (!atomic_load(&signaled)) return 35;
    virgl_renderer_context_destroy(7);
    virgl_renderer_resource_unref(12);
    if (probe(8, 2, 12, 12, 106)) return 25;
    if (metal) {
        if (metal_read(metal_fd, metal)) return 42;
        close(metal_fd);
        printf("Metal source survives producer/owner exit and parent unref\n");
    }
    if (probe(8, 3, 12, 12, 107)) return 26;
    result = virgl_renderer_context_create_fence(8, 0, 1, 124);
    printf("receiver-fence=%d\n", result);
    if (result) return 12;
    for (int i = 0; i < 2000 && !atomic_load(&receiver_signaled); i++) usleep(1000);
    if (!atomic_load(&receiver_signaled)) return 13;
    printf("receiver-worker=alive-after-import\n");
    virgl_renderer_ctx_detach_resource(8, 12);
    virgl_renderer_context_destroy(8);
    virgl_renderer_resource_unmap(11);
    virgl_renderer_resource_unref(11);
    virgl_renderer_cleanup(NULL);
    printf("teardown=complete fence-complete=%d\n", atomic_load(&signaled));
    return result || !atomic_load(&signaled);
}
