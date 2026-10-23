// CPU loader/driver doubles for the real Fossilize + profile-layer chain.
// No Vulkan loader, ICD or GPU. Produced profiles are marked synthetic.
// SPDX-License-Identifier: MIT
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#include <vulkan/vk_layer.h>
#include "fossilize.hpp"
#include <atomic>
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <mutex>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

struct Dispatchable { void *key; unsigned index; };
static int instance_key;
static Dispatchable instance_object{&instance_key, 0}, physical_object{&instance_key, 0};
static Dispatchable device_objects[32];
static std::atomic<unsigned> created{0}, destroyed{0};
static std::mutex print_lock;
static std::string mode;
static PFN_vkGetInstanceProcAddr profile_gipa, fossil_gipa;
static PFN_vkGetDeviceProcAddr profile_gdpa, fossil_gdpa;
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL driver_gipa(VkInstance, const char *);
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL driver_gdpa(VkDevice, const char *);

static VKAPI_ATTR VkResult VKAPI_CALL create_instance(const VkInstanceCreateInfo *, const VkAllocationCallbacks *, VkInstance *out) {
    *out = reinterpret_cast<VkInstance>(&instance_object); return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL destroy_instance(VkInstance, const VkAllocationCallbacks *) {}
static VKAPI_ATTR void VKAPI_CALL properties(VkPhysicalDevice, VkPhysicalDeviceProperties *out) {
    memset(out, 0, sizeof(*out)); strcpy(out->deviceName, "CPU device double; no GPU");
    out->apiVersion = VK_API_VERSION_1_3; out->limits.maxPushConstantsSize = 256;
}
static VKAPI_ATTR VkResult VKAPI_CALL create_device(VkPhysicalDevice, const VkDeviceCreateInfo *, const VkAllocationCallbacks *, VkDevice *out) {
    if (mode == "failed-create") return VK_ERROR_FEATURE_NOT_PRESENT;
    unsigned i = created.fetch_add(1); assert(i < 32);
    device_objects[i] = {&device_objects[i], i};
    *out = reinterpret_cast<VkDevice>(&device_objects[i]); return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL destroy_device(VkDevice, const VkAllocationCallbacks *) { ++destroyed; }
static VKAPI_ATTR VkResult VKAPI_CALL shader(VkDevice, const VkShaderModuleCreateInfo *, const VkAllocationCallbacks *, VkShaderModule *out) {
    *out = reinterpret_cast<VkShaderModule>(uintptr_t(100)); return VK_SUCCESS;
}
static VKAPI_ATTR VkResult VKAPI_CALL layout(VkDevice, const VkPipelineLayoutCreateInfo *, const VkAllocationCallbacks *, VkPipelineLayout *out) {
    *out = reinterpret_cast<VkPipelineLayout>(uintptr_t(200)); return VK_SUCCESS;
}
static VKAPI_ATTR VkResult VKAPI_CALL compute(VkDevice, VkPipelineCache, uint32_t count, const VkComputePipelineCreateInfo *, const VkAllocationCallbacks *, VkPipeline *out) {
    for (uint32_t i = 0; i < count; ++i) out[i] = reinterpret_cast<VkPipeline>(uintptr_t(300 + i));
    return VK_SUCCESS;
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL driver_gipa(VkInstance, const char *name) {
    if (!strcmp(name, "vkCreateInstance")) return reinterpret_cast<PFN_vkVoidFunction>(create_instance);
    if (!strcmp(name, "vkDestroyInstance")) return reinterpret_cast<PFN_vkVoidFunction>(destroy_instance);
    if (!strcmp(name, "vkCreateDevice")) return reinterpret_cast<PFN_vkVoidFunction>(create_device);
    if (!strcmp(name, "vkGetPhysicalDeviceProperties")) return reinterpret_cast<PFN_vkVoidFunction>(properties);
    return nullptr;
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL driver_gdpa(VkDevice, const char *name) {
    if (!strcmp(name, "vkGetDeviceProcAddr")) return reinterpret_cast<PFN_vkVoidFunction>(driver_gdpa);
    if (!strcmp(name, "vkDestroyDevice")) return reinterpret_cast<PFN_vkVoidFunction>(destroy_device);
    if (!strcmp(name, "vkCreateShaderModule")) return reinterpret_cast<PFN_vkVoidFunction>(shader);
    if (!strcmp(name, "vkCreatePipelineLayout")) return reinterpret_cast<PFN_vkVoidFunction>(layout);
    if (!strcmp(name, "vkCreateComputePipelines")) return reinterpret_cast<PFN_vkVoidFunction>(compute);
    return nullptr;
}

static VkDevice make_device(VkInstance instance, unsigned input) {
    VkLayerDeviceLink lower = {};
    lower.pfnNextGetInstanceProcAddr = driver_gipa; lower.pfnNextGetDeviceProcAddr = driver_gdpa;
    VkLayerDeviceLink upper = {};
    upper.pNext = &lower; upper.pfnNextGetInstanceProcAddr = profile_gipa; upper.pfnNextGetDeviceProcAddr = profile_gdpa;
    VkLayerDeviceCreateInfo link = {};
    link.sType = VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO; link.function = VK_LAYER_LINK_INFO;
    link.u.pLayerInfo = mode == "no-bridge" ? &lower : &upper;
    VkPhysicalDeviceFeatures2 features = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
    features.features.robustBufferAccess = 1; features.features.geometryShader = input & 1; features.pNext = &link;
    VkBaseInStructure unknown = {VkStructureType(0x7ffffe00), reinterpret_cast<const VkBaseInStructure *>(&features)};
    float priority = 0.75f;
    VkDeviceQueueCreateInfo q = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
    q.queueCount = 1; q.pQueuePriorities = &priority;
    VkDeviceCreateInfo info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
    info.pNext = mode == "unknown-pnext" ? static_cast<const void *>(&unknown) : &features;
    info.queueCreateInfoCount = 1; info.pQueueCreateInfos = &q;
    auto create = reinterpret_cast<PFN_vkCreateDevice>(fossil_gipa(instance, "vkCreateDevice"));
    VkDevice result = VK_NULL_HANDLE;
    VkResult code = create(reinterpret_cast<VkPhysicalDevice>(&physical_object), &info, nullptr, &result);
    assert(code == (mode == "failed-create" ? VK_ERROR_FEATURE_NOT_PRESENT : VK_SUCCESS));
    return result;
}
static void record(VkDevice device, unsigned input) {
    uint32_t code[] = {0x07230203, 0x00010000, 0, input + 1, 0};
    VkShaderModuleCreateInfo s = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
    s.pCode = code; s.codeSize = sizeof(code);
    Fossilize::Hash expected = 0;
    assert(Fossilize::Hashing::compute_hash_shader_module(s, &expected));
    auto make_shader = reinterpret_cast<PFN_vkCreateShaderModule>(fossil_gdpa(device, "vkCreateShaderModule"));
    VkShaderModule module;
    assert(make_shader(device, &s, nullptr, &module) == VK_SUCCESS);
    VkPipelineLayoutCreateInfo l = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    VkPipelineLayout pipeline_layout;
    auto make_layout = reinterpret_cast<PFN_vkCreatePipelineLayout>(fossil_gdpa(device, "vkCreatePipelineLayout"));
    assert(make_layout(device, &l, nullptr, &pipeline_layout) == VK_SUCCESS);
    VkComputePipelineCreateInfo p = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO};
    p.layout = pipeline_layout;
    p.stage.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    p.stage.stage = VK_SHADER_STAGE_COMPUTE_BIT; p.stage.module = module; p.stage.pName = "main";
    VkPipeline pipeline;
    auto make_compute = reinterpret_cast<PFN_vkCreateComputePipelines>(fossil_gdpa(device, "vkCreateComputePipelines"));
    assert(make_compute(device, VK_NULL_HANDLE, 1, &p, nullptr, &pipeline) == VK_SUCCESS);
    std::lock_guard<std::mutex> guard(print_lock);
    printf("CPU_DEVICE {\"input\":%u,\"geometry\":%u,\"module_hash\":\"%016llx\"}\n",
           input, input & 1, (unsigned long long)expected);
    fflush(stdout);
}
static void close_device(VkDevice device) {
    auto destroy = reinterpret_cast<PFN_vkDestroyDevice>(fossil_gdpa(device, "vkDestroyDevice"));
    destroy(device, nullptr);
}
int main(int argc, char **argv) {
    assert(argc == 4); mode = argv[3];
    char pid[32]; snprintf(pid, sizeof(pid), "%ld", long(getpid()));
    setenv("LIMEN_FOSSILIZE_CAPTURE_PID", mode == "wrong-pid" ? "0" : pid, 1);
    setenv("LIMEN_FOSSILIZE_CAPTURE_APPLICATION", mode == "wrong-app" ? "different.exe" : "cpu-fixture.exe", 1);
    void *capture = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!capture) { fprintf(stderr, "%s\n", dlerror()); return 2; }
    auto negotiate = reinterpret_cast<PFN_vkNegotiateLoaderLayerInterfaceVersion>(dlsym(capture, "vkNegotiateLoaderLayerInterfaceVersion"));
    VkNegotiateLayerInterface n = {};
    n.sType = LAYER_NEGOTIATE_INTERFACE_STRUCT; n.loaderLayerInterfaceVersion = 2;
    assert(negotiate(&n) == VK_SUCCESS); profile_gipa = n.pfnGetInstanceProcAddr; profile_gdpa = n.pfnGetDeviceProcAddr;
    void *fossil = dlopen(argv[2], RTLD_NOW | RTLD_LOCAL);
    if (!fossil) { fprintf(stderr, "%s\n", dlerror()); return 2; }
    fossil_gipa = reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(fossil, "VK_LAYER_fossilize_GetInstanceProcAddr"));
    fossil_gdpa = reinterpret_cast<PFN_vkGetDeviceProcAddr>(dlsym(fossil, "VK_LAYER_fossilize_GetDeviceProcAddr"));
    assert(fossil_gipa && fossil_gdpa);
    VkLayerInstanceLink lower = {}; lower.pfnNextGetInstanceProcAddr = driver_gipa;
    VkLayerInstanceLink upper = {}; upper.pNext = &lower; upper.pfnNextGetInstanceProcAddr = profile_gipa;
    VkLayerInstanceCreateInfo link = {};
    link.sType = VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO; link.function = VK_LAYER_LINK_INFO;
    link.u.pLayerInfo = mode == "no-bridge" ? &lower : &upper;
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app.pApplicationName = "cpu-fixture.exe"; app.pEngineName = "DXVK"; app.apiVersion = VK_API_VERSION_1_3;
    VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO}; info.pNext = &link; info.pApplicationInfo = &app;
    auto create = reinterpret_cast<PFN_vkCreateInstance>(fossil_gipa(VK_NULL_HANDLE, "vkCreateInstance"));
    VkInstance instance;
    assert(create(&info, nullptr, &instance) == VK_SUCCESS);
    if (mode == "concurrent") {
        std::vector<std::thread> threads;
        for (unsigned i = 0; i < 4; ++i) threads.emplace_back([=] {
            VkDevice d = make_device(instance, i); record(d, i); close_device(d);
        });
        for (auto &t : threads) t.join();
    } else if (mode == "device-limit") {
        for (unsigned i = 0; i < 10; ++i) {
            VkDevice d = make_device(instance, i); record(d, i); close_device(d);
        }
    } else {
        VkDevice a = make_device(instance, 0);
        if (a) {
            VkDevice b = mode == "two-devices" ? make_device(instance, 1) : VK_NULL_HANDLE;
            if (b) record(b, 1); // Deliberately record/close in the opposite order.
            record(a, 0);
            if (mode == "abort") _exit(0);
            if (mode == "leaked-device") return 0;
            if (b) close_device(b);
            close_device(a);
        }
    }
    auto destroy = reinterpret_cast<PFN_vkDestroyInstance>(fossil_gipa(instance, "vkDestroyInstance"));
    destroy(instance, nullptr);
    assert(created == destroyed);
    return 0;
}
