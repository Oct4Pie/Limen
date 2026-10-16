/* Native/guest Vulkan creation correctness; tiny shaders aren't a timing baseline. */
#define _POSIX_C_SOURCE 200809L
#include <vulkan/vulkan.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { fprintf(stderr, "%s: %d\n", #call, r); exit(1); } } while (0)

static VkShaderModule module(VkDevice device, const char *path) {
    FILE *file = fopen(path, "rb"); if (!file) { perror(path); exit(1); }
    fseek(file, 0, SEEK_END); long length = ftell(file); rewind(file);
    if (length <= 0 || length % 4) exit(1);
    uint32_t *code = malloc((size_t)length); if (!code) exit(1);
    if (fread(code, 1, (size_t)length, file) != (size_t)length) exit(1);
    fclose(file);
    VkShaderModuleCreateInfo info = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = (size_t)length, .pCode = code };
    VkShaderModule shader; CHECK(vkCreateShaderModule(device, &info, NULL, &shader)); free(code); return shader;
}

static VkResult graphics(VkDevice device, VkPipelineLayout layout, VkRenderPass pass, VkShaderModule shader) {
    VkPipelineShaderStageCreateInfo stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = shader, .pName = "main" };
    VkPipelineVertexInputStateCreateInfo vi = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO };
    VkPipelineInputAssemblyStateCreateInfo ia = { .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST };
    VkPipelineRasterizationStateCreateInfo rs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .rasterizerDiscardEnable = VK_TRUE, .lineWidth = 1.0f };
    VkGraphicsPipelineCreateInfo info = { .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .stageCount = 1, .pStages = &stage, .pVertexInputState = &vi, .pInputAssemblyState = &ia, .pRasterizationState = &rs, .layout = layout, .renderPass = pass };
    VkPipeline pipeline = VK_NULL_HANDLE;
    VkResult result = vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &info, NULL, &pipeline);
    if (result != VK_SUCCESS && pipeline != VK_NULL_HANDLE) { fprintf(stderr, "failed single create returned a handle\n"); exit(1); }
    vkDestroyPipeline(device, pipeline, NULL);
    return result;
}

struct work_barrier { pthread_mutex_t mutex; pthread_cond_t cond; unsigned ready, total; };
struct thread_work { VkDevice device; VkPipelineLayout layout; VkShaderModule shader; uint32_t index, pipelines, family; struct work_barrier *barrier; };
static void *compile(void *data) {
    struct thread_work *work = data;
    /* This is the game-thread history that selects Venus's old async heuristic. */
    VkCommandPoolCreateInfo pci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = work->family };
    VkCommandPool pool; CHECK(vkCreateCommandPool(work->device, &pci, NULL, &pool));
    VkCommandBufferAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    VkCommandBuffer command; CHECK(vkAllocateCommandBuffers(work->device, &ai, &command));
    VkCommandBufferBeginInfo begin = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK(vkBeginCommandBuffer(command, &begin)); CHECK(vkEndCommandBuffer(command));
    printf("SHADER_PROBE_THREAD_READY:index=%u\n", work->index); fflush(stdout);
    pthread_mutex_lock(&work->barrier->mutex);
    if (++work->barrier->ready == work->barrier->total) pthread_cond_broadcast(&work->barrier->cond);
    while (work->barrier->ready != work->barrier->total) pthread_cond_wait(&work->barrier->cond, &work->barrier->mutex);
    pthread_mutex_unlock(&work->barrier->mutex);
    /* Cacheless calls on a shared device are legal without external locking. */
    for (uint32_t i = 0; i < work->pipelines; i++) {
        uint32_t value = work->index * work->pipelines + i;
        VkSpecializationMapEntry entry = { .constantID = 0, .offset = 0, .size = sizeof(value) };
        VkSpecializationInfo spec = { .mapEntryCount = 1, .pMapEntries = &entry, .dataSize = sizeof(value), .pData = &value };
        VkComputePipelineCreateInfo info = { .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = work->shader, .pName = "main", .pSpecializationInfo = &spec }, .layout = work->layout };
        VkPipeline pipeline; CHECK(vkCreateComputePipelines(work->device, VK_NULL_HANDLE, 1, &info, NULL, &pipeline));
        vkDestroyPipeline(work->device, pipeline, NULL);
    }
    vkDestroyCommandPool(work->device, pool, NULL);
    return NULL;
}

int main(int argc, char **argv) {
    if (argc != 7) { fprintf(stderr, "usage: %s control.vert.spv subgroup.vert.spv work.comp.spv threads pipelines expect-rejection\n", argv[0]); return 2; }
    unsigned threads = (unsigned)strtoul(argv[4], NULL, 10), pipelines = (unsigned)strtoul(argv[5], NULL, 10);
    if (!threads || threads > 64 || !pipelines || pipelines > 10000) return 2;
    uint32_t ext_count = 0; CHECK(vkEnumerateInstanceExtensionProperties(NULL, &ext_count, NULL));
    VkExtensionProperties *extensions = calloc(ext_count, sizeof(*extensions));
    CHECK(vkEnumerateInstanceExtensionProperties(NULL, &ext_count, extensions));
    const char *portability = VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME;
    int portable = 0; for (uint32_t i = 0; i < ext_count; i++) portable |= !strcmp(extensions[i].extensionName, portability); free(extensions);
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "Limen shader pipelines", .apiVersion = VK_API_VERSION_1_3 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app, .enabledExtensionCount = portable ? 1u : 0u, .ppEnabledExtensionNames = &portability, .flags = portable ? VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR : 0 };
    VkInstance instance; CHECK(vkCreateInstance(&ici, NULL, &instance));
    uint32_t count = 0; CHECK(vkEnumeratePhysicalDevices(instance, &count, NULL)); if (count != 1) { fprintf(stderr, "expected exactly one selected device, got %u\n", count); return 1; }
    VkPhysicalDevice physical; CHECK(vkEnumeratePhysicalDevices(instance, &count, &physical));
    VkPhysicalDeviceSubgroupProperties subgroup = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES };
    VkPhysicalDeviceDriverProperties driver = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES, .pNext = &subgroup };
    VkPhysicalDeviceProperties2 properties = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver };
    vkGetPhysicalDeviceProperties2(physical, &properties);
    printf("SHADER_PROBE_DRIVER:id=%u name=%s subgroups=%#x\n", driver.driverID, driver.driverName, subgroup.supportedStages);
    uint32_t family_count = 0; vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, NULL);
    VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families)); vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, families);
    uint32_t family = 0; while (family < family_count && (families[family].queueFlags & 3) != 3) family++; free(families); if (family == family_count) return 1;
    float priority = 1;
    VkDeviceQueueCreateInfo queue = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority };
    CHECK(vkEnumerateDeviceExtensionProperties(physical, NULL, &ext_count, NULL)); extensions = calloc(ext_count, sizeof(*extensions)); CHECK(vkEnumerateDeviceExtensionProperties(physical, NULL, &ext_count, extensions));
    const char *subset = "VK_KHR_portability_subset"; portable = 0;
    for (uint32_t i = 0; i < ext_count; i++) portable |= !strcmp(extensions[i].extensionName, subset); free(extensions);
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue, .enabledExtensionCount = portable ? 1u : 0u, .ppEnabledExtensionNames = &subset };
    VkDevice device; CHECK(vkCreateDevice(physical, &dci, NULL, &device));
    VkPipelineLayoutCreateInfo lci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO };
    VkPipelineLayout layout; CHECK(vkCreatePipelineLayout(device, &lci, NULL, &layout));
    VkSubpassDescription subpass = { .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS };
    VkRenderPassCreateInfo rpci = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .subpassCount = 1, .pSubpasses = &subpass };
    VkRenderPass pass; CHECK(vkCreateRenderPass(device, &rpci, NULL, &pass));
    VkShaderModule control = module(device, argv[1]), bad = module(device, argv[2]), compute = module(device, argv[3]);
    CHECK(graphics(device, layout, pass, control));
    const char *gate = getenv("LIMEN_SHADER_PROBE_GATE");
    if (gate) {
        puts("SHADER_PROBE_GATE_READY"); fflush(stdout);
        FILE *ready;
        while (!(ready = fopen(gate, "r"))) {
            struct timespec pause = { .tv_nsec = 10000000 }; nanosleep(&pause, NULL);
        }
        fclose(ready);
    }
    VkResult result = graphics(device, layout, pass, bad);
    printf("SHADER_PROBE_VERTEX_SUBGROUP:result=%d\n", result);
    int expected_error = atoi(argv[6]);
    if (expected_error == 1) expected_error = VK_ERROR_FEATURE_NOT_PRESENT;
    if (expected_error && result != expected_error) return 1;
    CHECK(graphics(device, layout, pass, control));
    pthread_t workers[64]; struct thread_work work[64];
    struct work_barrier barrier = { PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, 0, threads };
    for (unsigned i = 0; i < threads; i++) { work[i] = (struct thread_work){ device, layout, compute, i, pipelines, family, &barrier }; if (pthread_create(&workers[i], NULL, compile, &work[i])) return 1; }
    for (unsigned i = 0; i < threads; i++) if (pthread_join(workers[i], NULL)) return 1;
    pthread_mutex_destroy(&barrier.mutex); pthread_cond_destroy(&barrier.cond);
    CHECK(vkDeviceWaitIdle(device));
    vkDestroyShaderModule(device, control, NULL); vkDestroyShaderModule(device, bad, NULL); vkDestroyShaderModule(device, compute, NULL);
    vkDestroyRenderPass(device, pass, NULL); vkDestroyPipelineLayout(device, layout, NULL); vkDestroyDevice(device, NULL); vkDestroyInstance(instance, NULL);
    printf("SHADER_PROBE_OK:threads=%u pipelines=%u\n", threads, threads * pipelines); return 0;
}
