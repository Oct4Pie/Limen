/* SPDX-License-Identifier: MIT.
 * Pixel check for KK tessellation through the converter's mesh emulation.
 *
 *   msc-tess-draw tri|quad static|dynamic|sample|indirect|count vert.spv tesc.spv tese.spv frag.spv
 *
 * tri: two 3-point patches of opposite winding with back-face culling,
 * non-indexed. quad: two 4-point patches, indexed (uint16, firstIndex 2,
 * vertexOffset 1) with two instances. Vertex inputs come from a vertex
 * buffer and the tessellation levels from push constants. "dynamic" sets
 * the patch size with vkCmdSetPatchControlPointsEXT, as VKD3D-Proton does.
 * "sample" renders at 4x with sampleShadingEnable and resolves; pair it with
 * a fragment shader that reads gl_SampleID or gl_FragCoord. "indirect" issues
 * the same geometry as two indirect draws in one call (multiDrawIndirect);
 * "count" issues those two draws through vkCmdDrawIndirectCount with a count
 * of 1, so only the first draw may appear.
 * The pixels go to stdout as hex so LIMEN_KK_MSC_TESS=0 and =1 runs can be
 * compared.
 */
#include <vulkan/vulkan.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(call) do { VkResult r_ = (call); if (r_ != VK_SUCCESS) { \
   fprintf(stderr, "%s: %d\n", #call, r_); exit(1); } } while (0)
enum { W = 64, H = 64 };

static VkDevice dev;
static VkPhysicalDevice phys;

static uint32_t *read_file(const char *path, size_t *size) {
   FILE *f = fopen(path, "rb");
   if (!f) { perror(path); exit(1); }
   fseek(f, 0, SEEK_END); *size = (size_t)ftell(f); fseek(f, 0, SEEK_SET);
   uint32_t *data = malloc(*size);
   if (!data || fread(data, 1, *size, f) != *size) exit(1);
   fclose(f);
   return data;
}

static VkShaderModule module(const char *path) {
   size_t size; uint32_t *code = read_file(path, &size);
   VkShaderModuleCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .codeSize = size, .pCode = code};
   VkShaderModule m; CHECK(vkCreateShaderModule(dev, &ci, NULL, &m)); free(code);
   return m;
}

static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags want) {
   VkPhysicalDeviceMemoryProperties p; vkGetPhysicalDeviceMemoryProperties(phys, &p);
   for (uint32_t i = 0; i < p.memoryTypeCount; i++)
      if ((bits & (1u << i)) && (p.memoryTypes[i].propertyFlags & want) == want) return i;
   exit(1);
}

static VkBuffer buffer(VkDeviceSize size, VkBufferUsageFlags usage, const void *data, VkDeviceMemory *out) {
   VkBufferCreateInfo bci = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
   VkBuffer b; CHECK(vkCreateBuffer(dev, &bci, NULL, &b));
   VkMemoryRequirements req; vkGetBufferMemoryRequirements(dev, b, &req);
   VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size,
      .memoryTypeIndex = memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                     VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
   VkDeviceMemory mem; CHECK(vkAllocateMemory(dev, &ai, NULL, &mem));
   CHECK(vkBindBufferMemory(dev, b, mem, 0));
   if (data) {
      void *map; CHECK(vkMapMemory(dev, mem, 0, size, 0, &map));
      memcpy(map, data, size); vkUnmapMemory(dev, mem);
   }
   if (out) *out = mem;
   return b;
}

static void barrier(VkCommandBuffer cb, VkImage img, VkImageLayout from, VkImageLayout to,
                    VkAccessFlags src, VkAccessFlags dst, VkPipelineStageFlags s, VkPipelineStageFlags d) {
   VkImageMemoryBarrier b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = src,
      .dstAccessMask = dst, .oldLayout = from, .newLayout = to,
      .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
      .image = img, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
   vkCmdPipelineBarrier(cb, s, d, 0, 0, NULL, 0, NULL, 1, &b);
}

struct vertex { float x, y, r, g, b, a; };

int main(int argc, char **argv) {
   if (argc != 7 || (strcmp(argv[1], "tri") && strcmp(argv[1], "quad")) ||
       (strcmp(argv[2], "static") && strcmp(argv[2], "dynamic") && strcmp(argv[2], "sample") &&
        strcmp(argv[2], "indirect") && strcmp(argv[2], "count"))) {
      fprintf(stderr, "usage: %s tri|quad static|dynamic|sample|indirect|count vert tesc tese frag\n", argv[0]);
      return 2;
   }
   const bool quad = !strcmp(argv[1], "quad");
   const bool dynamic = !strcmp(argv[2], "dynamic");
   const bool sample = !strcmp(argv[2], "sample");
   const bool count = !strcmp(argv[2], "count");
   const bool indirect = count || !strcmp(argv[2], "indirect");
   const VkSampleCountFlagBits samples = sample ? VK_SAMPLE_COUNT_4_BIT : VK_SAMPLE_COUNT_1_BIT;
   const uint32_t points = quad ? 4 : 3;
   VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
   const char *portability = VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME;
   VkInstanceCreateInfo ici = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
      .flags = VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR, .enabledExtensionCount = 1,
      .ppEnabledExtensionNames = &portability};
   VkInstance inst; CHECK(vkCreateInstance(&ici, NULL, &inst));
   uint32_t n = 1; CHECK(vkEnumeratePhysicalDevices(inst, &n, &phys) < 0 ? VK_ERROR_UNKNOWN : VK_SUCCESS);
   VkPhysicalDeviceProperties props; vkGetPhysicalDeviceProperties(phys, &props);
   fprintf(stderr, "device %s\n", props.deviceName);

   float priority = 1;
   VkDeviceQueueCreateInfo qci = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
      .queueFamilyIndex = 0, .queueCount = 1, .pQueuePriorities = &priority};
   VkPhysicalDeviceExtendedDynamicState2FeaturesEXT eds2 = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_2_FEATURES_EXT,
      .extendedDynamicState2PatchControlPoints = dynamic};
   VkPhysicalDeviceVulkan12Features f12 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
      .pNext = &eds2, .drawIndirectCount = count};
   VkPhysicalDeviceVulkan13Features f13 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
      .pNext = &f12, .dynamicRendering = VK_TRUE};
   VkPhysicalDeviceFeatures2 f2 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f13,
      .features = {.tessellationShader = VK_TRUE, .sampleRateShading = sample,
                   .multiDrawIndirect = indirect}};
   const char *eds2_name = VK_EXT_EXTENDED_DYNAMIC_STATE_2_EXTENSION_NAME;
   VkDeviceCreateInfo dci = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &f2,
      .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci,
      .enabledExtensionCount = dynamic, .ppEnabledExtensionNames = &eds2_name};
   CHECK(vkCreateDevice(phys, &dci, NULL, &dev));
   VkQueue queue; vkGetDeviceQueue(dev, 0, 0, &queue);
   PFN_vkCmdSetPatchControlPointsEXT set_points =
      (PFN_vkCmdSetPatchControlPointsEXT)vkGetDeviceProcAddr(dev, "vkCmdSetPatchControlPointsEXT");
   if (dynamic && !set_points) { fprintf(stderr, "no vkCmdSetPatchControlPointsEXT\n"); return 1; }

   const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
   VkImage images[2] = {VK_NULL_HANDLE, VK_NULL_HANDLE};
   VkImageView views[2] = {VK_NULL_HANDLE, VK_NULL_HANDLE};
   for (unsigned i = 0; i < (sample ? 2u : 1u); i++) {
      VkImageCreateInfo imci = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
         .imageType = VK_IMAGE_TYPE_2D, .format = format, .extent = {W, H, 1}, .mipLevels = 1,
         .arrayLayers = 1, .samples = i ? VK_SAMPLE_COUNT_1_BIT : samples,
         .tiling = VK_IMAGE_TILING_OPTIMAL,
         .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | (i || !sample ? VK_IMAGE_USAGE_TRANSFER_SRC_BIT : 0)};
      CHECK(vkCreateImage(dev, &imci, NULL, &images[i]));
      VkMemoryRequirements ireq; vkGetImageMemoryRequirements(dev, images[i], &ireq);
      VkMemoryAllocateInfo iai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
         .allocationSize = ireq.size,
         .memoryTypeIndex = memory_type(ireq.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
      VkDeviceMemory imem; CHECK(vkAllocateMemory(dev, &iai, NULL, &imem));
      CHECK(vkBindImageMemory(dev, images[i], imem, 0));
      VkImageViewCreateInfo ivi = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = images[i],
         .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
         .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
      CHECK(vkCreateImageView(dev, &ivi, NULL, &views[i]));
   }
   VkImage target = images[0], output = sample ? images[1] : images[0];

   const struct vertex tri[6] = {
      {-0.9f, -0.8f, 1, 0, 0, 1}, {-0.1f, -0.8f, 0, 1, 0, 1}, {-0.5f, 0.6f, 0, 0, 1, 1},
      {0.1f, -0.6f, 1, 1, 0, 1}, {0.5f, 0.8f, 0, 1, 1, 1}, {0.9f, -0.6f, 1, 0, 1, 1}};
   const struct vertex quads[9] = {
      {0, 0, 0, 0, 0, 0},
      {-0.9f, -0.9f, 1, 0, 0, 1}, {-0.2f, -0.9f, 0, 1, 0, 1}, {-0.2f, -0.1f, 0, 0, 1, 1}, {-0.9f, -0.1f, 1, 1, 1, 1},
      {-0.6f, 0.1f, 1, 1, 0, 1}, {0.4f, 0.1f, 0, 1, 1, 1}, {0.4f, 0.9f, 1, 0, 1, 1}, {-0.6f, 0.9f, 0.5f, 0.5f, 0.5f, 1}};
   const uint16_t indices[10] = {7, 7, 0, 1, 2, 3, 4, 5, 6, 7};
   VkBuffer vbuf = buffer(quad ? sizeof(quads) : sizeof(tri), VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
                          quad ? (const void *)quads : (const void *)tri, NULL);
   VkBuffer ibuf = buffer(sizeof(indices), VK_BUFFER_USAGE_INDEX_BUFFER_BIT, indices, NULL);
   const VkDrawIndirectCommand tri_draws[2] = {{3, 1, 0, 0}, {3, 1, 3, 0}};
   const VkDrawIndexedIndirectCommand quad_draws[2] = {{4, 2, 2, 1, 0}, {4, 2, 6, 1, 0}};
   VkBuffer dbuf = buffer(sizeof(quad_draws), VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
                          quad ? (const void *)quad_draws : (const void *)tri_draws, NULL);
   const uint32_t one = 1;
   VkBuffer cbuf = buffer(sizeof(one), VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT, &one, NULL);

   VkPushConstantRange range = {VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, 0, 8};
   VkPipelineLayoutCreateInfo lci = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
      .pushConstantRangeCount = 1, .pPushConstantRanges = &range};
   VkPipelineLayout layout; CHECK(vkCreatePipelineLayout(dev, &lci, NULL, &layout));
   const VkShaderStageFlagBits stage_bits[4] = {VK_SHADER_STAGE_VERTEX_BIT,
      VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
      VK_SHADER_STAGE_FRAGMENT_BIT};
   VkPipelineShaderStageCreateInfo stages[4];
   for (unsigned i = 0; i < 4; i++)
      stages[i] = (VkPipelineShaderStageCreateInfo){.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = stage_bits[i], .module = module(argv[3 + i]), .pName = "main"};
   VkVertexInputBindingDescription binding = {0, sizeof(struct vertex), VK_VERTEX_INPUT_RATE_VERTEX};
   VkVertexInputAttributeDescription attributes[2] = {
      {0, 0, VK_FORMAT_R32G32_SFLOAT, 0}, {1, 0, VK_FORMAT_R32G32B32A32_SFLOAT, 8}};
   VkPipelineVertexInputStateCreateInfo vin = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
      .vertexBindingDescriptionCount = 1, .pVertexBindingDescriptions = &binding,
      .vertexAttributeDescriptionCount = 2, .pVertexAttributeDescriptions = attributes};
   VkPipelineInputAssemblyStateCreateInfo ia = {.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
      .topology = VK_PRIMITIVE_TOPOLOGY_PATCH_LIST};
   VkPipelineTessellationStateCreateInfo ts = {.sType = VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
      .patchControlPoints = dynamic ? 3 : points};
   VkViewport viewport = {0, 0, W, H, 0, 1};
   VkRect2D scissor = {{0, 0}, {W, H}};
   VkPipelineViewportStateCreateInfo vp = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
      .viewportCount = 1, .pViewports = &viewport, .scissorCount = 1, .pScissors = &scissor};
   VkPipelineRasterizationStateCreateInfo rs = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
      .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = quad ? VK_CULL_MODE_NONE : VK_CULL_MODE_BACK_BIT,
      .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1};
   VkPipelineMultisampleStateCreateInfo ms = {.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
      .rasterizationSamples = samples, .sampleShadingEnable = sample, .minSampleShading = 1};
   VkPipelineColorBlendAttachmentState blend = {.colorWriteMask = 0xf};
   VkPipelineColorBlendStateCreateInfo cb = {.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
      .attachmentCount = 1, .pAttachments = &blend};
   VkDynamicState dynamic_state = VK_DYNAMIC_STATE_PATCH_CONTROL_POINTS_EXT;
   VkPipelineDynamicStateCreateInfo dyn = {.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
      .dynamicStateCount = dynamic, .pDynamicStates = &dynamic_state};
   VkPipelineRenderingCreateInfo rendering = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
      .colorAttachmentCount = 1, .pColorAttachmentFormats = &format};
   VkGraphicsPipelineCreateInfo pci = {.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
      .pNext = &rendering, .stageCount = 4, .pStages = stages, .pVertexInputState = &vin,
      .pInputAssemblyState = &ia, .pTessellationState = &ts, .pViewportState = &vp,
      .pRasterizationState = &rs, .pMultisampleState = &ms, .pColorBlendState = &cb,
      .pDynamicState = &dyn, .layout = layout, .basePipelineIndex = -1};
   VkPipeline pipeline; CHECK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &pci, NULL, &pipeline));

   const VkDeviceSize bytes = W * H * 4;
   VkDeviceMemory rmem;
   VkBuffer readback = buffer(bytes, VK_BUFFER_USAGE_TRANSFER_DST_BIT, NULL, &rmem);
   VkCommandPoolCreateInfo cpi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
   VkCommandPool pool; CHECK(vkCreateCommandPool(dev, &cpi, NULL, &pool));
   VkCommandBufferAllocateInfo cai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
      .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
   VkCommandBuffer cmd; CHECK(vkAllocateCommandBuffers(dev, &cai, &cmd));
   VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
   CHECK(vkBeginCommandBuffer(cmd, &begin));
   const VkPipelineStageFlags out = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
   barrier(cmd, target, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, 0,
           VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, out);
   if (sample)
      barrier(cmd, output, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, 0,
              VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, out);
   VkRenderingAttachmentInfo color = {.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
      .imageView = views[0], .imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
      .resolveMode = sample ? VK_RESOLVE_MODE_AVERAGE_BIT : VK_RESOLVE_MODE_NONE,
      .resolveImageView = views[1], .resolveImageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
      .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
      .clearValue = {.color = {.float32 = {0.05f, 0.05f, 0.05f, 1}}}};
   VkRenderingInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = scissor, .layerCount = 1,
      .colorAttachmentCount = 1, .pColorAttachments = &color};
   vkCmdBeginRendering(cmd, &ri);
   vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
   if (dynamic) set_points(cmd, points);
   const float levels[2] = {quad ? 3.4f : 4.0f, quad ? 2.6f : 3.0f};
   vkCmdPushConstants(cmd, layout, VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, 0, sizeof(levels), levels);
   VkDeviceSize zero = 0;
   vkCmdBindVertexBuffers(cmd, 0, 1, &vbuf, &zero);
   if (quad)
      vkCmdBindIndexBuffer(cmd, ibuf, 0, VK_INDEX_TYPE_UINT16);
   if (count && quad)
      vkCmdDrawIndexedIndirectCount(cmd, dbuf, 0, cbuf, 0, 2, sizeof(VkDrawIndexedIndirectCommand));
   else if (count)
      vkCmdDrawIndirectCount(cmd, dbuf, 0, cbuf, 0, 2, sizeof(VkDrawIndirectCommand));
   else if (indirect && quad)
      vkCmdDrawIndexedIndirect(cmd, dbuf, 0, 2, sizeof(VkDrawIndexedIndirectCommand));
   else if (indirect)
      vkCmdDrawIndirect(cmd, dbuf, 0, 2, sizeof(VkDrawIndirectCommand));
   else if (quad)
      vkCmdDrawIndexed(cmd, 8, 2, 2, 1, 0);
   else
      vkCmdDraw(cmd, 6, 1, 0, 0);
   vkCmdEndRendering(cmd);
   barrier(cmd, output, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
           VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, out,
           VK_PIPELINE_STAGE_TRANSFER_BIT);
   VkBufferImageCopy copy = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .imageExtent = {W, H, 1}};
   vkCmdCopyImageToBuffer(cmd, output, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, readback, 1, &copy);
   CHECK(vkEndCommandBuffer(cmd));
   VkSubmitInfo si = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd};
   CHECK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
   CHECK(vkQueueWaitIdle(queue));
   uint32_t *pixels; CHECK(vkMapMemory(dev, rmem, 0, bytes, 0, (void **)&pixels));
   unsigned covered = 0;
   for (unsigned i = 0; i < W * H; i++) {
      printf("%08x%c", pixels[i], (i + 1) % W ? ' ' : '\n');
      covered += pixels[i] != pixels[0];
   }
   fprintf(stderr, "covered %u of %u\n", covered, W * H);
   return covered ? 0 : 1;
}
