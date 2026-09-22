/* Native Vulkan diagnostic: no guest, no game state. The geometry SPIR-V is
 * supplied by the caller; use the local KSl dump to reproduce its compiler bug.
 * --draw checks XFB records for a point list; --triangles switches that draw
 * and the matching SPIR-V to one triangle emitting three vertices. Neither
 * mode qualifies multi-stream transform feedback. --counter proves the one
 * supported counter-buffer resume path: capture resumes at byte 24 and End
 * records byte 96. */
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { \
    fprintf(stderr, "%s: VkResult %d\n", #call, r); exit(1); } } while (0)

static VkShaderModuleCreateInfo load_shader(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) exit(2);
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    rewind(f);
    if (size <= 0 || size % 4) exit(2);
    uint32_t *code = malloc((size_t)size);
    if (!code || fread(code, 1, (size_t)size, f) != (size_t)size) exit(2);
    fclose(f);
    return (VkShaderModuleCreateInfo){ .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = (size_t)size, .pCode = code };
}

static void *buffer(VkPhysicalDevice physical, VkDevice device, VkBufferUsageFlags usage,
                    VkBuffer *buf, VkDeviceMemory *mem) {
    VkBufferCreateInfo bi = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = 4096, .usage = usage };
    CHECK(vkCreateBuffer(device, &bi, NULL, buf));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(device, *buf, &req);
    VkPhysicalDeviceMemoryProperties props;
    vkGetPhysicalDeviceMemoryProperties(physical, &props);
    uint32_t type;
    for (type = 0; type < props.memoryTypeCount; ++type)
        if ((req.memoryTypeBits & (1u << type)) &&
            (props.memoryTypes[type].propertyFlags & (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
             VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) == (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
             VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) break;
    if (type == props.memoryTypeCount) exit(2);
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = type };
    CHECK(vkAllocateMemory(device, &ai, NULL, mem));
    CHECK(vkBindBufferMemory(device, *buf, *mem, 0));
    void *mapped;
    CHECK(vkMapMemory(device, *mem, 0, VK_WHOLE_SIZE, 0, &mapped));
    return mapped;
}

int main(int argc, char **argv) {
    if (argc < 3 || argc > 8) return 2;
    int draw = 0;
    int triangles = 0;
    int separate_inputs = 0;
    int geometry_only = 0;
    int counter = 0;
    for (int argument = 3; argument < argc; ++argument) {
        if (!strcmp(argv[argument], "--draw")) draw = 1;
        else if (!strcmp(argv[argument], "--triangles")) triangles = 1;
        else if (!strcmp(argv[argument], "--separate-inputs")) separate_inputs = 1;
        else if (!strcmp(argv[argument], "--geometry-only")) geometry_only = 1;
        else if (!strcmp(argv[argument], "--counter")) counter = 1;
        else return 2;
    }
    if (triangles && !draw) return 2;
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "asterion-geometry-xfb-regression", .apiVersion = VK_API_VERSION_1_2 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app };
    VkInstance instance;
    CHECK(vkCreateInstance(&ici, NULL, &instance));
    uint32_t count = 1;
    VkPhysicalDevice physical;
    CHECK(vkEnumeratePhysicalDevices(instance, &count, &physical));
    if (!count) return 2;
    VkPhysicalDeviceTransformFeedbackFeaturesEXT xfb = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TRANSFORM_FEEDBACK_FEATURES_EXT };
    VkPhysicalDeviceMaintenance5FeaturesKHR maintenance5 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_5_FEATURES_KHR, .pNext = &xfb };
    VkPhysicalDeviceVulkan12Features v12 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &maintenance5 };
    VkPhysicalDeviceFeatures2 features = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        .pNext = &v12 };
    vkGetPhysicalDeviceFeatures2(physical, &features);
    if (!features.features.geometryShader || !xfb.transformFeedback || !maintenance5.maintenance5) return 2;
    float priority = 1;
    VkDeviceQueueCreateInfo qi = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = 0, .queueCount = 1, .pQueuePriorities = &priority };
    const char *exts[] = { "VK_KHR_portability_subset", VK_EXT_TRANSFORM_FEEDBACK_EXTENSION_NAME,
        VK_KHR_MAINTENANCE_5_EXTENSION_NAME };
    VkDeviceCreateInfo di = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = &features, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qi,
        .enabledExtensionCount = 3, .ppEnabledExtensionNames = exts };
    VkDevice device;
    CHECK(vkCreateDevice(physical, &di, NULL, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, 0, 0, &queue);
    VkShaderModuleCreateInfo shaders[] = { load_shader(argv[1]), load_shader(argv[2]) };
    VkShaderModule modules[2];
    for (int i = 0; i < 2; ++i) CHECK(vkCreateShaderModule(device, &shaders[i], NULL, &modules[i]));
    VkPipelineShaderStageCreateInfo stages[] = {
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
          .module = modules[0], .pName = "main" },
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_GEOMETRY_BIT,
          .module = modules[1], .pName = "main" } };
    VkPipelineLayoutCreateInfo li = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO };
    VkPipelineLayout layout;
    CHECK(vkCreatePipelineLayout(device, &li, NULL, &layout));
    VkSubpassDescription subpass = { .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS };
    VkRenderPassCreateInfo ri = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .subpassCount = 1, .pSubpasses = &subpass };
    VkRenderPass pass;
    CHECK(vkCreateRenderPass(device, &ri, NULL, &pass));
    VkVertexInputBindingDescription bindings[] = {
        { .binding = 0, .stride = separate_inputs ? 12 : 24 },
        { .binding = 1, .stride = 12 },
    };
    VkVertexInputAttributeDescription attrs[] = {
        { .location = 0, .binding = 0, .format = VK_FORMAT_R32G32B32_SFLOAT },
        { .location = 1, .binding = separate_inputs ? 1 : 0, .format = VK_FORMAT_R32G32B32_SFLOAT,
          .offset = separate_inputs ? 0 : 12 } };
    VkPipelineVertexInputStateCreateInfo vi = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = separate_inputs ? 2 : 1, .pVertexBindingDescriptions = bindings,
        .vertexAttributeDescriptionCount = 2, .pVertexAttributeDescriptions = attrs };
    VkPipelineInputAssemblyStateCreateInfo ia = { .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = triangles ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST : VK_PRIMITIVE_TOPOLOGY_POINT_LIST };
    VkViewport viewport = { .width = 64, .height = 64, .maxDepth = 1 };
    VkRect2D scissor = { .extent = {64, 64} };
    VkPipelineViewportStateCreateInfo vp = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        .viewportCount = 1, .pViewports = &viewport, .scissorCount = 1, .pScissors = &scissor };
    VkPipelineRasterizationStateCreateInfo rs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .rasterizerDiscardEnable = VK_FALSE, .lineWidth = 1 };
    VkPipelineMultisampleStateCreateInfo ms = { .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT };
    VkGraphicsPipelineCreateInfo pi = { .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .stageCount = 2, .pStages = stages, .pVertexInputState = &vi, .pInputAssemblyState = &ia,
        .pViewportState = &vp, .pRasterizationState = &rs, .pMultisampleState = &ms,
        .layout = layout, .renderPass = pass };
    VkPipeline pipeline;
    CHECK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pi, NULL, &pipeline));
    puts("ordinary-module geometry pipeline compiled");
    if (!geometry_only) {
        for (int i = 0; i < 2; ++i) {
            stages[i].module = VK_NULL_HANDLE;
            stages[i].pNext = &shaders[i];
        }
        VkPipeline control;
        CHECK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pi, NULL, &control));
        vkDestroyPipeline(device, control, NULL);
        puts("inline-module geometry pipeline compiled");
        pi.stageCount = 1;
        CHECK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pi, NULL, &control));
        vkDestroyPipeline(device, control, NULL);
        puts("inline-module vertex-only control compiled");
    }
    fflush(stdout);
    int status = 0;
    if (draw) {
        VkBuffer input, normal_input, output, counter_buffer;
        VkDeviceMemory input_mem, normal_input_mem, output_mem, counter_mem;
        float *src = buffer(physical, device, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &input, &input_mem);
        float *normal_src = separate_inputs
            ? buffer(physical, device, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &normal_input, &normal_input_mem)
            : src;
        float *dst = buffer(physical, device, VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_BUFFER_BIT_EXT, &output, &output_mem);
        uint32_t *counter_dst = counter ? buffer(physical, device,
            VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_COUNTER_BUFFER_BIT_EXT, &counter_buffer, &counter_mem) : NULL;
        const float expected[] = { 1, 2, 3, 4, 5, 6, 7, 8, 9,
            10, 11, 12, 13, 14, 15, 16, 17, 18 };
        if (separate_inputs) {
            const float positions[] = { 1, 2, 3, 7, 8, 9, 13, 14, 15 };
            const float normals[] = { 4, 5, 6, 10, 11, 12, 16, 17, 18 };
            memcpy(src, positions, sizeof(positions));
            memcpy(normal_src, normals, sizeof(normals));
        } else {
            memcpy(src, expected, sizeof(expected));
        }
        memset(dst, 0xcd, 4096);
        if (counter) *counter_dst = 24;
        VkFramebufferCreateInfo fi = { .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
            .renderPass = pass, .width = 64, .height = 64, .layers = 1 };
        VkFramebuffer framebuffer;
        CHECK(vkCreateFramebuffer(device, &fi, NULL, &framebuffer));
        VkCommandPoolCreateInfo pci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO };
        VkCommandPool pool;
        CHECK(vkCreateCommandPool(device, &pci, NULL, &pool));
        VkCommandBufferAllocateInfo cai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
        VkCommandBuffer cmd;
        CHECK(vkAllocateCommandBuffers(device, &cai, &cmd));
        VkCommandBufferBeginInfo cbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
        CHECK(vkBeginCommandBuffer(cmd, &cbi));
        VkRenderPassBeginInfo rbi = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
            .renderPass = pass, .framebuffer = framebuffer, .renderArea = scissor };
        vkCmdBeginRenderPass(cmd, &rbi, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        VkDeviceSize offset = 0, size = 4096;
        if (separate_inputs) {
            VkBuffer inputs[] = { input, normal_input };
            VkDeviceSize input_offsets[] = { 0, 0 };
            vkCmdBindVertexBuffers(cmd, 0, 2, inputs, input_offsets);
        } else {
            vkCmdBindVertexBuffers(cmd, 0, 1, &input, &offset);
        }
        PFN_vkCmdBindTransformFeedbackBuffersEXT bind_xfb = (PFN_vkCmdBindTransformFeedbackBuffersEXT)
            vkGetDeviceProcAddr(device, "vkCmdBindTransformFeedbackBuffersEXT");
        PFN_vkCmdBeginTransformFeedbackEXT begin_xfb = (PFN_vkCmdBeginTransformFeedbackEXT)
            vkGetDeviceProcAddr(device, "vkCmdBeginTransformFeedbackEXT");
        PFN_vkCmdEndTransformFeedbackEXT end_xfb = (PFN_vkCmdEndTransformFeedbackEXT)
            vkGetDeviceProcAddr(device, "vkCmdEndTransformFeedbackEXT");
        if (!bind_xfb || !begin_xfb || !end_xfb) return 2;
        bind_xfb(cmd, 0, 1, &output, &offset, &size);
        begin_xfb(cmd, 0, counter ? 1 : 0, counter ? &counter_buffer : NULL, counter ? &offset : NULL);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        end_xfb(cmd, 0, counter ? 1 : 0, counter ? &counter_buffer : NULL, counter ? &offset : NULL);
        vkCmdEndRenderPass(cmd);
        VkMemoryBarrier barrier = { .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
            .srcAccessMask = VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT |
                (counter ? VK_ACCESS_TRANSFORM_FEEDBACK_COUNTER_WRITE_BIT_EXT : 0),
            .dstAccessMask = VK_ACCESS_HOST_READ_BIT };
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFORM_FEEDBACK_BIT_EXT,
            VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
        CHECK(vkEndCommandBuffer(cmd));
        VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
        CHECK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
        CHECK(vkQueueWaitIdle(queue));
        VkMappedMemoryRange invalidate = { .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
            .memory = output_mem, .offset = 0, .size = VK_WHOLE_SIZE };
        CHECK(vkInvalidateMappedMemoryRanges(device, 1, &invalidate));
        if (counter) {
            invalidate.memory = counter_mem;
            CHECK(vkInvalidateMappedMemoryRanges(device, 1, &invalidate));
        }
        const int xfb_start = counter ? 6 : 0;
        for (int i = 0; i < 18; ++i) if (expected[i] != dst[xfb_start + i]) {
            fprintf(stderr, "XFB[%d]: expected %g, got %g\n", xfb_start + i, expected[i], dst[xfb_start + i]);
            status = 1;
        }
        if (counter && *counter_dst != 96) {
            fprintf(stderr, "XFB counter: expected byte 96, got %u\n", *counter_dst);
            status = 1;
        }
        if (!status) puts(triangles
            ? (counter ? "triangle transform-feedback counter resume passed" : "triangle transform-feedback records passed")
            : (counter ? "point transform-feedback counter resume passed" : "three distinct point transform-feedback records passed"));
        vkDestroyCommandPool(device, pool, NULL);
        vkDestroyFramebuffer(device, framebuffer, NULL);
        vkDestroyBuffer(device, input, NULL); vkDestroyBuffer(device, output, NULL);
        vkFreeMemory(device, input_mem, NULL); vkFreeMemory(device, output_mem, NULL);
        if (counter) {
            vkDestroyBuffer(device, counter_buffer, NULL);
            vkFreeMemory(device, counter_mem, NULL);
        }
        if (separate_inputs) {
            vkDestroyBuffer(device, normal_input, NULL);
            vkFreeMemory(device, normal_input_mem, NULL);
        }
    }
    vkDestroyPipeline(device, pipeline, NULL);
    vkDestroyRenderPass(device, pass, NULL);
    vkDestroyPipelineLayout(device, layout, NULL);
    for (int i = 0; i < 2; ++i) { vkDestroyShaderModule(device, modules[i], NULL); free((void *)shaders[i].pCode); }
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    return status;
}
