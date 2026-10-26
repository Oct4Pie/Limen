/* SPDX-License-Identifier: MIT */
#define _POSIX_C_SOURCE 200809L
#include <vulkan/vulkan.h>
#ifdef LIMEN_USE_VOLK
#include "volk.h"
#endif
#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

static VkDevice
make_device(VkPhysicalDevice physical, uint32_t family)
{
   float priority = 1;
   VkDeviceQueueCreateInfo queue = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
      .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority };
   VkDeviceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
      .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue };
   VkDevice device;
   assert(vkCreateDevice(physical, &info, NULL, &device) == VK_SUCCESS);
#ifdef LIMEN_USE_VOLK
   volkLoadDevice(device);
#endif
   return device;
}

static void
exercise(VkDevice device, uint32_t family, const char *path,
           bool failure, bool asynchronous)
{
   FILE *file = fopen(path, "rb");
   assert(file && !fseek(file, 0, SEEK_END));
   long size = ftell(file);
   assert(size > 0 && size % 4 == 0 && !fseek(file, 0, SEEK_SET));
   uint32_t *code = malloc(size);
   assert(code && fread(code, size, 1, file) == 1);
   fclose(file);
   VkShaderModuleCreateInfo module_info = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .codeSize = size, .pCode = code };
   VkShaderModule module;
   assert(vkCreateShaderModule(device, &module_info, NULL, &module) == VK_SUCCESS);
   free(code);
   VkPipelineLayoutCreateInfo layout_info = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO };
   VkPipelineLayout layout;
   assert(vkCreatePipelineLayout(device, &layout_info, NULL, &layout) == VK_SUCCESS);
   VkComputePipelineCreateInfo pipeline_info = { .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
      .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main" }, .layout = layout };
   VkPipeline pipeline = VK_NULL_HANDLE;
   bool dedupe_test = !failure && getenv("LIMEN_FUTURE_TEST_DEDUPE");
   VkPipelineCache cache = VK_NULL_HANDLE;
   if (dedupe_test || (failure && getenv("LIMEN_FUTURE_TEST_FLAGS"))) {
      VkPipelineCacheCreateInfo cache_info = { .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO };
      assert(vkCreatePipelineCache(device, &cache_info, NULL, &cache) == VK_SUCCESS);
   }
   VkResult created = vkCreateComputePipelines(device, cache, 1, &pipeline_info, NULL, &pipeline);
   printf("FUTURE_FAILURE:create=%d injected=%d async=%d\n", created, failure, asynchronous);
   if (failure && !asynchronous) {
      assert(created < 0 && pipeline == VK_NULL_HANDLE);
   } else {
      assert(created == VK_SUCCESS && pipeline != VK_NULL_HANDLE);
      VkPipeline peer = VK_NULL_HANDLE;
      VkPipelineCache peer_cache = VK_NULL_HANDLE;
      if (dedupe_test) {
         VkPipelineCacheCreateInfo cache_info = { .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO };
         assert(vkCreatePipelineCache(device, &cache_info, NULL, &peer_cache) == VK_SUCCESS);
         assert(vkCreateComputePipelines(device, peer_cache, 1, &pipeline_info,
            NULL, &peer) == VK_SUCCESS);
         puts("FUTURE_DEDUPE:two-identical-pipelines separate-api-caches=1");
      }
      if (failure && getenv("LIMEN_FUTURE_TEST_FLAGS")) {
         /* The parent waits for this future's failed completion record before
          * releasing stdin. The device is still healthy: no draw has used it.
          * A cached failed future must fail the first element immediately,
          * leaving the later element uncreated under EARLY_RETURN. */
         puts("FUTURE_FLAGS:pending-created");
         fflush(stdout);
         assert(getchar() == 'c');
         VkComputePipelineCreateInfo batch[2] = {pipeline_info, pipeline_info};
         batch[0].flags = VK_PIPELINE_CREATE_EARLY_RETURN_ON_FAILURE_BIT;
         VkPipeline outputs[2] = {VK_NULL_HANDLE, VK_NULL_HANDLE};
         VkResult result = vkCreateComputePipelines(device, cache,
            2, batch, NULL, outputs);
         printf("FUTURE_FLAGS:result=%d first_null=%d second_null=%d\n",
            result, outputs[0] == VK_NULL_HANDLE, outputs[1] == VK_NULL_HANDLE);
         assert(result < 0 && !outputs[0] && !outputs[1]);
         vkDestroyPipeline(device, pipeline, NULL);
         vkDestroyPipelineCache(device, cache, NULL);
         vkDestroyShaderModule(device, module, NULL);
         vkDestroyPipelineLayout(device, layout, NULL);
         return;
      }
      VkCommandPoolCreateInfo pool_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
         .queueFamilyIndex = family };
      VkCommandPool pool;
      assert(vkCreateCommandPool(device, &pool_info, NULL, &pool) == VK_SUCCESS);
      VkCommandBufferAllocateInfo alloc = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
         .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
      VkCommandBuffer cmd;
      assert(vkAllocateCommandBuffers(device, &alloc, &cmd) == VK_SUCCESS);
      VkCommandBufferBeginInfo begin = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
      assert(vkBeginCommandBuffer(cmd, &begin) == VK_SUCCESS);
      vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
      vkCmdDispatch(cmd, 1, 1, 1);
      if (peer) {
         vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, peer);
         vkCmdDispatch(cmd, 1, 1, 1);
      }
      VkResult ended = vkEndCommandBuffer(cmd);
      printf("FUTURE_FAILURE:end=%d injected=%d\n", ended, failure);
      if (failure && !getenv("LIMEN_FUTURE_INJECT_HOST"))
         assert(ended == VK_ERROR_DEVICE_LOST);
      if (ended == VK_SUCCESS) {
         VkQueue queue;
         vkGetDeviceQueue(device, family, 0, &queue);
         VkFenceCreateInfo fence_info = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
         VkFence fence;
         assert(vkCreateFence(device, &fence_info, NULL, &fence) == VK_SUCCESS);
         VkSubmitInfo submit = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
            .commandBufferCount = 1, .pCommandBuffers = &cmd };
         VkResult submitted = vkQueueSubmit(queue, 1, &submit, fence);
         VkResult waited = vkWaitForFences(device, 1, &fence, VK_TRUE,
            submitted == VK_SUCCESS ? 5000000000ull : 0);
         if (failure)
            assert(vkGetFenceStatus(device, fence) == VK_ERROR_DEVICE_LOST);
         printf("FUTURE_FAILURE:submit=%d fence=%d injected=%d\n", submitted, waited, failure);
         assert(waited == (failure ? VK_ERROR_DEVICE_LOST : VK_SUCCESS));
         vkDestroyFence(device, fence, NULL);
      } else {
         assert(failure && ended == VK_ERROR_DEVICE_LOST);
      }
      vkDestroyCommandPool(device, pool, NULL);
      vkDestroyPipeline(device, pipeline, NULL);
      if (peer)
         vkDestroyPipeline(device, peer, NULL);
      if (peer_cache)
         vkDestroyPipelineCache(device, peer_cache, NULL);
   }
   if (cache)
      vkDestroyPipelineCache(device, cache, NULL);
   vkDestroyShaderModule(device, module, NULL);
   vkDestroyPipelineLayout(device, layout, NULL);
}

int main(int argc, char **argv)
{
   assert(argc == 3);
#ifdef LIMEN_USE_VOLK
   assert(volkInitialize() == VK_SUCCESS);
#endif
   bool asynchronous = atoi(argv[2]) != 0;
   VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
      .pApplicationName = "limen-pipeline-future-failure",
      .apiVersion = VK_API_VERSION_1_3 };
   VkInstanceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
      .pApplicationInfo = &app };
   VkInstance instance;
   assert(vkCreateInstance(&info, NULL, &instance) == VK_SUCCESS);
#ifdef LIMEN_USE_VOLK
   volkLoadInstance(instance);
#endif
   uint32_t count = 1;
   VkPhysicalDevice physical;
   assert(vkEnumeratePhysicalDevices(instance, &count, &physical) == VK_SUCCESS);
   uint32_t family_count = 0;
   vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, NULL);
   VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families));
   assert(families);
   vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, families);
   uint32_t family = 0;
   while (family < family_count && !(families[family].queueFlags & VK_QUEUE_COMPUTE_BIT)) ++family;
   free(families);
   assert(family < family_count);
   VkDevice a = make_device(physical, family), b = make_device(physical, family);
   if (getenv("LIMEN_FUTURE_TEST_DEDUPE")) {
      exercise(a, family, argv[1], false, asynchronous);
      vkDestroyDevice(a, NULL);
      vkDestroyDevice(b, NULL);
      vkDestroyInstance(instance, NULL);
      puts("FUTURE_DEDUPE:both-pipelines-submitted=1");
      return 0;
   }
   bool host_injection = getenv("LIMEN_FUTURE_INJECT_HOST") != NULL;
   if (!host_injection)
      assert(!setenv("LIMEN_KK_MSC_WORKER_TEST_FAULT", "converter-error", 1));
   exercise(a, family, argv[1], true, asynchronous);
   if (!host_injection)
      assert(!unsetenv("LIMEN_KK_MSC_WORKER_TEST_FAULT"));
   exercise(b, family, argv[1], false, asynchronous);
   vkDestroyDevice(a, NULL);
   vkDestroyDevice(b, NULL);
   vkDestroyInstance(instance, NULL);
   puts("FUTURE_FAILURE:contained=1 other_device_submits=1");
   return 0;
}
