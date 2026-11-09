/* SPDX-License-Identifier: MIT.
 * Reuse the existing image/submit/reset fixture with eight distinct indirect
 * tessellated triangles. Check each triangle's position and colour, not just
 * a nonempty image. Batch 1 and 8 must render identical readbacks.
 */
#include <vulkan/vulkan.h>
#include <assert.h>
#include <unistd.h>
static VkResult test_device(VkPhysicalDevice, const VkDeviceCreateInfo *, const VkAllocationCallbacks *, VkDevice *);
static VkResult test_pipeline(VkDevice, VkPipelineCache, uint32_t, const VkGraphicsPipelineCreateInfo *, const VkAllocationCallbacks *, VkPipeline *);
static void test_draw(VkCommandBuffer, uint32_t, uint32_t, uint32_t, uint32_t);
static VkResult test_map(VkDevice, VkDeviceMemory, VkDeviceSize, VkDeviceSize, VkMemoryMapFlags, void **);
static void test_unmap(VkDevice, VkDeviceMemory);
static void test_destroy(VkDevice, const VkAllocationCallbacks *);
#define vkCreateDevice test_device
#define vkCreateGraphicsPipelines test_pipeline
#define vkCmdDraw test_draw
#define vkMapMemory test_map
#define vkUnmapMemory test_unmap
#define vkDestroyDevice test_destroy
#define main image_fixture_main
#include "kosmickrisp_geometry_shader.c"
#undef main
#undef vkCreateDevice
#undef vkCreateGraphicsPipelines
#undef vkCmdDraw
#undef vkMapMemory
#undef vkUnmapMemory
#undef vkDestroyDevice
static VkDevice test_dev;
static VkPhysicalDevice test_phys;
static VkBuffer indirect;
static VkDeviceMemory indirect_mem, mapped_mem;
static void *readback_pixels;
static const char *tes_path;
static unsigned checked_images;

static VkResult test_device(VkPhysicalDevice phys, const VkDeviceCreateInfo *info,
                           const VkAllocationCallbacks *alloc, VkDevice *out)
{
   VkDeviceCreateInfo copy = *info;
   VkPhysicalDeviceFeatures features = *info->pEnabledFeatures;
   features.tessellationShader = features.multiDrawIndirect = features.drawIndirectFirstInstance = VK_TRUE;
   copy.pEnabledFeatures = &features;
   VkResult r = vkCreateDevice(phys, &copy, alloc, out);
   test_dev = *out; test_phys = phys;
   return r;
}

static VkResult test_pipeline(VkDevice dev, VkPipelineCache cache, uint32_t count,
                             const VkGraphicsPipelineCreateInfo *info,
                             const VkAllocationCallbacks *alloc, VkPipeline *out)
{
   assert(count == 1 && info->stageCount == 3);
   VkShaderModule tes = load_shader(dev, tes_path);
   assert(tes);
   VkPipelineShaderStageCreateInfo stages[4] = {info->pStages[0], info->pStages[1], info->pStages[1], info->pStages[2]};
   stages[1].stage = VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT;
   stages[2].stage = VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT;
   stages[2].module = tes;
   VkGraphicsPipelineCreateInfo copy = *info;
   VkPipelineInputAssemblyStateCreateInfo ia = *info->pInputAssemblyState;
   ia.topology = VK_PRIMITIVE_TOPOLOGY_PATCH_LIST;
   VkPipelineTessellationStateCreateInfo ts = {
      .sType = VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO, .patchControlPoints = 3};
   copy.pStages = stages; copy.stageCount = 4;
   copy.pInputAssemblyState = &ia; copy.pTessellationState = &ts;
   VkResult r = vkCreateGraphicsPipelines(dev, cache, 1, &copy, alloc, out);
   vkDestroyShaderModule(dev, tes, NULL);
   return r;
}

static void test_draw(VkCommandBuffer cmd, uint32_t vertices, uint32_t instances,
                      uint32_t first, uint32_t base)
{
   (void)vertices; (void)instances; (void)first; (void)base;
   if (!indirect) {
      VkBufferCreateInfo bi = {.sType=VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
         .size=8*sizeof(VkDrawIndirectCommand), .usage=VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT};
      assert(vkCreateBuffer(test_dev, &bi, NULL, &indirect) == VK_SUCCESS);
      VkMemoryRequirements req; vkGetBufferMemoryRequirements(test_dev, indirect, &req);
      VkMemoryAllocateInfo ai = {.sType=VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
         .allocationSize=req.size, .memoryTypeIndex=memory_type(test_phys, req.memoryTypeBits,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT|VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
      assert(ai.memoryTypeIndex != UINT32_MAX);
      assert(vkAllocateMemory(test_dev, &ai, NULL, &indirect_mem) == VK_SUCCESS);
      assert(vkBindBufferMemory(test_dev, indirect, indirect_mem, 0) == VK_SUCCESS);
      VkDrawIndirectCommand *draws;
      assert(vkMapMemory(test_dev, indirect_mem, 0, bi.size, 0, (void **)&draws) == VK_SUCCESS);
      for (unsigned i=0; i<8; i++) draws[i]=(VkDrawIndirectCommand){3, 1, 0, i};
      vkUnmapMemory(test_dev, indirect_mem);
   }
   const char *delay = getenv("LIMEN_TESS_TEST_DELAY_US");
   if (delay) usleep((useconds_t)strtoul(delay, NULL, 10));
   vkCmdDrawIndirect(cmd, indirect, 0, 8, sizeof(VkDrawIndirectCommand));
}

static VkResult test_map(VkDevice dev, VkDeviceMemory mem, VkDeviceSize off,
                         VkDeviceSize size, VkMemoryMapFlags flags, void **out)
{
   VkResult r = vkMapMemory(dev, mem, off, size, flags, out);
   if (r == VK_SUCCESS && size == IMAGE_BYTES) { mapped_mem=mem; readback_pixels=*out; }
   return r;
}

static void test_unmap(VkDevice dev, VkDeviceMemory mem)
{
   if (mem == mapped_mem && readback_pixels) {
      const uint8_t *pixels=readback_pixels;
      for (unsigned i=0; i<8; i++) {
         const uint8_t *pixel=pixels+(32*64+4+i*8)*4;
         int red=(int)((i+1)*255.0/8.0+0.5);
         if (abs((int)pixel[0]-red)>1 || pixel[1]!=255 || pixel[2]!=0 || pixel[3]!=255) {
            fprintf(stderr,"TESS_BATCH_PIXEL_FAIL:draw=%u:actual=%u,%u,%u,%u:expected=%d,255,0,255\n",
               i,pixel[0],pixel[1],pixel[2],pixel[3],red); abort();
         }
      }
      checked_images++; readback_pixels=NULL;
   }
   vkUnmapMemory(dev, mem);
}

static void test_destroy(VkDevice dev, const VkAllocationCallbacks *alloc)
{
   if (indirect) vkDestroyBuffer(dev,indirect,NULL);
   if (indirect_mem) vkFreeMemory(dev,indirect_mem,NULL);
   vkDestroyDevice(dev,alloc);
}

int main(int argc, char **argv)
{
   if (argc!=5) return 2;
   tes_path=argv[3];
   char *args[]={argv[0],argv[1],argv[2],argv[4],"triangles","3","1"};
   int r=image_fixture_main(7,args);
   if (!r) printf("TESS_BATCH_PASS:images=%u:triangles-per-image=8:checked-components=%u\n",checked_images,checked_images*32);
   return r;
}
