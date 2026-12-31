/* Build this file alone for Vulkan + core, or define RHI_VULKAN_NO_CORE
 * when a separate TU provides the backend-neutral dispatcher. */
#if !defined(RHI_VULKAN_NO_CORE) && !defined(RHI_IMPLEMENTATION)
#define RHI_IMPLEMENTATION
#endif
#include "rhi.h"
#include "rhi_texture_chain.h"
#include "rhi_resident_packet.h"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#ifdef _WIN32
/* Also works if a unity TU included vulkan.h before this file. */
#include <vulkan/vulkan_win32.h>
#endif

#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RV_FRAME_COUNT 2u

#define RV_PERSISTENT_BUFFER_CAPACITY 256u
#define RV_FRAME_BUFFER_CAPACITY 128u
#define RV_BUFFER_CAPACITY (RV_PERSISTENT_BUFFER_CAPACITY + RV_FRAME_COUNT * RV_FRAME_BUFFER_CAPACITY)
#define RV_TEXTURE_CAPACITY 256u
#define RV_SAMPLER_CAPACITY 128u
#define RV_PIPELINE_CAPACITY 64u
#define RV_FALLBACK_DRAWS 256u
#define RV_FALLBACK_CACHE_CAPACITY (RV_FALLBACK_DRAWS * 2u)
#define RV_UPLOAD_BYTES (1024u * 1024u)
#define RV_GENERATION_SHIFT 14u
#define RV_MAX_GENERATION (UINT32_MAX >> RV_GENERATION_SHIFT)
#define RV_KIND_MASK 3u
#define RV_KIND_SHIFT 12u
#define RV_KIND_PIPELINE 3u
#define RV_TARGET_CAPACITY 64u
/* Target attachment retires with its owning target, not the texture list. */
#define RV_TARGET_TEXTURE_RETIRED UINT32_C(0x80000000)

#ifndef HUE_RV_TARGET_TYPE_DEFINED
#define HUE_RV_TARGET_TYPE_DEFINED
typedef struct rv_target {
    uint32_t generation;
    uint32_t retire_mask;
    rhi_texture_t texture;
    uint32_t width;
    uint32_t height;
    VkFormat color_format;
    VkImageLayout layout;
    VkBool32 sampled;
    VkImage depth_image;
    VkDeviceMemory depth_memory;
    VkImageView depth_view;
    VkImageLayout depth_layout;
    rhi_texture_t depth_texture;
} rv_target_t;
#endif

typedef struct rv_buffer {
    uint32_t generation;
    /* Nonzero only after logical destruction; each bit names a frame
     * fence that must complete before the allocation can be released. */
    uint32_t retire_mask;
    VkBuffer buffer;
    VkDeviceMemory memory;
    VkDeviceSize offset;
    VkDeviceSize size;
    uint32_t access,ordinary_generation; /* only opt-in resident storage */
    rhi_pipeline_t compact_owner;
    uint64_t compact_epoch;
} rv_buffer_t;

typedef struct rv_texture {
    uint32_t generation;
    uint32_t retire_mask;
    VkImage image;
    VkDeviceMemory memory;
    VkImageView view;
    rv_target_t *depth_owner; /* non-null for sampled target depth */
    rv_target_t *color_owner; /* target color: reject sampling before first store */
} rv_texture_t;

typedef struct rv_sampler {
    uint32_t generation;
    uint32_t retire_mask;
    VkSampler sampler;
} rv_sampler_t;

typedef struct rv_pipeline {
    uint32_t generation;
    uint32_t retire_mask;
    uint32_t mesh,depth_only;
    VkFormat color_format;
    VkPipeline pipeline;
    VkPipelineLayout layout;
    VkDescriptorSetLayout set_layout;
    rhi_auto_bind_t auto_bind[RHI_MAX_AUTO_BIND];
    uint32_t auto_bind_count;
    uint32_t push_size;
} rv_pipeline_t;

typedef struct rv_mapped_buffer {
    VkBuffer buffer;
    VkDeviceMemory memory;
    void *data;
    VkBool32 coherent;
} rv_mapped_buffer_t;

#define RV_KERNEL_CAPACITY 16u
#define RV_RESIDENT_PIPELINES 16u
#define RV_RESIDENT_DISPATCHES 64u
#define RV_RESIDENT_GENERATION_BASE 0x20000u
#define RV_RESIDENT_GENERATIONS 0x10000u
#define RV_ORDINARY_GENERATION_MAX (RV_RESIDENT_GENERATION_BASE-1u)
static _Atomic uint32_t rv_resident_buffer_ids[RV_PERSISTENT_BUFFER_CAPACITY];
static _Atomic uint32_t rv_resident_pipeline_ids[RV_RESIDENT_PIPELINES];
typedef struct rv_resident {
    uint32_t generation,retire_mask,binding_count,groups;
    VkPipeline pipeline;VkPipelineLayout layout;VkDescriptorSetLayout bindings;VkDescriptorPool pool;
    VkDescriptorSet sets[RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES];
    rhi_resident_binding_t binding[RHI_RESIDENT_MAX_BINDINGS];
} rv_resident_t;
#define RV_COMPACT_PLANS 8u
#define RV_COMPACT_SLOT_BASE (RV_PIPELINE_CAPACITY+RV_KERNEL_CAPACITY+RV_RESIDENT_PIPELINES)
#define RV_COMPACT_TILE 256u
static _Atomic uint32_t rv_compact_ids[RV_COMPACT_PLANS];
typedef struct rv_compact_stage {
    VkPipeline pipeline;
    VkPipelineLayout layout;
    VkDescriptorSetLayout bindings;
    VkDescriptorPool pool;
    VkDescriptorSet sets[RV_FRAME_COUNT];
} rv_compact_stage_t;
typedef struct rv_compact_frame {
    rv_buffer_t counts, offsets, args;
} rv_compact_frame_t;
typedef struct rv_compact_plan {
    uint32_t generation,retire_mask,capacity,index_count,first_index;
    int32_t base_vertex;
    rhi_buffer_t indices,visible;
    uint64_t compact_epoch,draw_epoch;
    rv_compact_stage_t stages[3];
    rv_compact_frame_t frames[RV_FRAME_COUNT];
} rv_compact_plan_t;
typedef struct rv_kernel {
    uint32_t generation, width, capacity;
    VkPipeline pipeline;
    VkPipelineLayout layout;
    VkDescriptorSetLayout bindings;
    VkDescriptorPool pool;
    VkDescriptorSet set;
    rv_mapped_buffer_t input, output;
} rv_kernel_t;

typedef struct rv_resources {
    rv_buffer_t buffers[RV_BUFFER_CAPACITY];
    uint32_t retired_buffers,retired_textures,retired_samplers,retired_pipelines,retired_targets;
    rv_texture_t textures[RV_TEXTURE_CAPACITY];
    rv_sampler_t samplers[RV_SAMPLER_CAPACITY];
    rv_pipeline_t pipelines[RV_PIPELINE_CAPACITY];
    VkDescriptorSetLayout set_layout;
    VkDescriptorPool descriptor_pool;
    VkDescriptorSet set;
    rv_mapped_buffer_t upload_ring;
    VkDeviceSize upload_alignment;
    VkDeviceSize upload_stride;
    VkCommandPool transfer_pool;
    VkCommandBuffer transfer_cmd;
    VkFence transfer_fence;
    VkBool32 transfer_pending;
    rv_mapped_buffer_t transfer_staging;
    rv_texture_t transfer_texture;
    rv_buffer_t transfer_buffer;
} rv_resources_t;

/* Additional mapped pages belong to one frame slot, and may be reused
 * only after its submission fence completes. The original small arena
 * remains the fast path. One descriptor is still needed per logical slice. */
typedef struct rv_upload_page {
    rv_mapped_buffer_t allocation;
    VkDeviceSize capacity, cursor;
} rv_upload_page_t;

/* Per-frame immutable descriptor sets. Generation-tagged resource handles
 * form the identity; layouts remain alive until the frame fence. */
typedef struct rv_fallback_entry {
    VkDescriptorSetLayout layout;
    VkDescriptorSet set;
    uint32_t count;
    uint32_t handles[RHI_MAX_AUTO_BIND];
} rv_fallback_entry_t;
typedef struct rv_frame_resources {
    VkDescriptorPool *descriptor_pools;
    size_t descriptor_pool_count,descriptor_pool_capacity,descriptor_pool_cursor;
    uint32_t descriptor_pool_sets,descriptor_sets_used;
    rv_fallback_entry_t *fallback_cache;
    size_t fallback_cache_capacity;
    uint32_t upload_slots_used;
    VkDeviceSize upload_cursor;
    uint32_t upload_page_count;
    rv_upload_page_t upload_pages[RV_FRAME_BUFFER_CAPACITY];
} rv_frame_resources_t;

enum { RV_MAX_SWAP_IMAGES = 16, RV_MAX_SURFACE_FORMATS = 64 };

enum { RV_PROFILE_PASSES = 64, RV_PROFILE_QUERIES = 2 + 2 * RV_PROFILE_PASSES };
typedef struct rv_frame {
    VkQueryPool timestamps;
    uint32_t profile_count, profile_overflow;
    uint32_t profile_kind[RV_PROFILE_PASSES];
    uint32_t submitted;
    VkCommandPool pool;
    VkCommandBuffer cmd;
    VkSemaphore acquired;
    VkFence fence;
    rv_frame_resources_t resources;
} rv_frame_t;

typedef struct rv_swap_image {
    VkImage image;
    VkImageView view;
    VkImage depth_image;
    VkDeviceMemory depth_memory;
    VkImageView depth_view;
    VkSemaphore rendered;
    VkFence present_fence;
    uint32_t present_pending;
} rv_swap_image_t;

typedef struct rv_swapchain {
    VkSwapchainKHR handle;
    VkExtent2D extent;
    VkExtent2D requested_extent;
    uint32_t image_count;
    rv_swap_image_t images[RV_MAX_SWAP_IMAGES];
} rv_swapchain_t;

typedef struct rv {
    rhi_log_fn log;
    void *log_user;
    rhi_surface_desc_t surface_desc;
    VkInstance instance;
    VkDebugUtilsMessengerEXT debug_messenger;
    PFN_vkDestroyDebugUtilsMessengerEXT destroy_debug;
    VkSurfaceKHR surface;
    VkPhysicalDevice physical;
    VkPhysicalDeviceLimits limits;
    VkPhysicalDeviceMemoryProperties memory_properties;
    VkQueueFamilyProperties queue_info;
    VkPipelineCache pipeline_cache;
    uint32_t mesh_enabled, budget_enabled, debug_enabled, max_mesh_groups, bc_compression;
    PFN_vkCmdDrawMeshTasksEXT draw_mesh;
    PFN_vkSetDebugUtilsObjectNameEXT set_name;
    PFN_vkCmdInsertDebugUtilsLabelEXT marker;
    uint64_t gpu_ns;
    uint32_t profile_passes;
    uint32_t last_frame;
    rv_kernel_t kernels[RV_KERNEL_CAPACITY];
    rv_resident_t resident[RV_RESIDENT_PIPELINES];
    uint32_t retired_resident,resident_cursor,swap_pass_active;
    rv_compact_plan_t compact[RV_COMPACT_PLANS];
    uint32_t retired_compact,compact_epoch_exhausted;
    uint64_t compact_epoch;
    VkDevice device;
    VkQueue graphics_queue;
    uint32_t graphics_family;
    VkFormat surface_format;
    VkFormat depth_format;
    uint32_t target_caps; /* immutable selected physical-device capability */
    VkColorSpaceKHR color_space;
    uint32_t bindless;
    uint32_t surface_maintenance;
    uint32_t present_fences;
    rv_swapchain_t swapchain;
    uint32_t image_index;
    uint32_t image_acquired;
    uint32_t headless;
    uint32_t frame_recording;
    uint32_t swapchain_stale;
    uint32_t rendered;
    uint32_t failed;
    uint32_t frame_index;
    rv_frame_t frames[RV_FRAME_COUNT];
    rv_resources_t resources;
    rv_target_t targets[RV_TARGET_CAPACITY];
    rv_target_t *target_active;
    rhi_target_t target_active_handle;
    uint32_t target_active_color,target_active_depth;
    rv_pipeline_t *active_pipeline;
    uint8_t push_data[RHI_MAX_PUSH_CONSTANTS];
    uint32_t push_size;
    struct rv *quarantine_next;
} rv_t;

/* Unknown live completion: retain native ownership until process teardown. */
static _Atomic(rv_t *) rv_quarantine_list;

static void rv_log(rv_t *v, const char *message)
{
    if (v->log) v->log(v->log_user, message);
}

static rhi_result_t rv_vk_result(rv_t *v, VkResult result, const char *operation)
{
    char message[256];
    if (result == VK_SUCCESS) return RHI_OK;
    if (result == VK_ERROR_DEVICE_LOST) v->failed=1;
    snprintf(message, sizeof message, "%s failed (VkResult %d)", operation, (int)result);
    rv_log(v, message);
    switch (result) {
    case VK_ERROR_OUT_OF_HOST_MEMORY:
    case VK_ERROR_OUT_OF_DEVICE_MEMORY:
        return RHI_ERROR_OUT_OF_MEMORY;
    case VK_ERROR_OUT_OF_POOL_MEMORY:
    case VK_ERROR_FRAGMENTED_POOL:
    case VK_ERROR_TOO_MANY_OBJECTS:
        return RHI_ERROR_LIMIT;
    case VK_ERROR_INCOMPATIBLE_DRIVER:
    case VK_ERROR_EXTENSION_NOT_PRESENT:
    case VK_ERROR_FEATURE_NOT_PRESENT:
    case VK_ERROR_LAYER_NOT_PRESENT:
    case VK_ERROR_FORMAT_NOT_SUPPORTED:
        return RHI_ERROR_UNSUPPORTED;
    default:
        return RHI_ERROR_BACKEND;
    }
}

static const VkDescriptorType rv_descriptor_types[] = {
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
    VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
    VK_DESCRIPTOR_TYPE_SAMPLER
};

static VkShaderStageFlags rv_graphics_stages(const rv_t *vk)
{
    return VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT |
        (vk->mesh_enabled ? VK_SHADER_STAGE_MESH_BIT_EXT : 0u);
}

static uint32_t rv_make_handle(uint32_t generation, uint32_t kind, uint32_t slot)
{
    /* Slots stop issuing handles at the last generation, avoiding wraparound. */
    return (generation << RV_GENERATION_SHIFT) | (kind << RV_KIND_SHIFT) | slot;
}

static uint32_t rv_handle_generation(uint32_t handle)
{
    return handle >> RV_GENERATION_SHIFT;
}

static uint32_t rv_handle_kind(uint32_t handle)
{
    return (handle >> RV_KIND_SHIFT) & RV_KIND_MASK;
}

static uint32_t rv_first_frame_buffer_slot(uint32_t frame_index)
{
    return RV_PERSISTENT_BUFFER_CAPACITY + frame_index * RV_FRAME_BUFFER_CAPACITY;
}

static rv_buffer_t *rv_find_buffer(rv_t *vk, rhi_buffer_t handle)
{
    const uint32_t index = handle & RHI_HANDLE_SLOT_MASK;
    const uint32_t frame_first = rv_first_frame_buffer_slot(vk->frame_index);
    rv_buffer_t *slot;
    if (rv_handle_kind(handle) != RHI_RESOURCE_BUFFER || index >= RV_BUFFER_CAPACITY)
        return NULL;
    if (index >= RV_PERSISTENT_BUFFER_CAPACITY &&
        (index < frame_first || index - frame_first >= RV_FRAME_BUFFER_CAPACITY))
        return NULL;
    slot = &vk->resources.buffers[index];
    return slot->buffer != VK_NULL_HANDLE && !slot->retire_mask && slot->generation == rv_handle_generation(handle)
        ? slot : NULL;
}

static rv_texture_t *rv_find_texture(rv_t *vk, rhi_texture_t handle)
{
    const uint32_t index = handle & RHI_HANDLE_SLOT_MASK;
    rv_texture_t *slot;
    if (rv_handle_kind(handle) != RHI_RESOURCE_TEXTURE || index >= RV_TEXTURE_CAPACITY)
        return NULL;
    slot = &vk->resources.textures[index];
    return slot->view != VK_NULL_HANDLE && !slot->retire_mask && slot->generation == rv_handle_generation(handle)
        ? slot : NULL;
}

static rv_sampler_t *rv_find_sampler(rv_t *vk, rhi_sampler_t handle)
{
    const uint32_t index = handle & RHI_HANDLE_SLOT_MASK;
    rv_sampler_t *slot;
    if (rv_handle_kind(handle) != RHI_RESOURCE_SAMPLER || index >= RV_SAMPLER_CAPACITY)
        return NULL;
    slot = &vk->resources.samplers[index];
    return slot->sampler != VK_NULL_HANDLE && !slot->retire_mask && slot->generation == rv_handle_generation(handle)
        ? slot : NULL;
}

static rv_pipeline_t *rv_find_pipeline(rv_t *vk, rhi_pipeline_t handle)
{
    const uint32_t index = handle & RHI_HANDLE_SLOT_MASK;
    rv_pipeline_t *slot;
    if (rv_handle_kind(handle) != RV_KIND_PIPELINE || index >= RV_PIPELINE_CAPACITY)
        return NULL;
    slot = &vk->resources.pipelines[index];
    return slot->pipeline != VK_NULL_HANDLE && !slot->retire_mask && slot->generation == rv_handle_generation(handle)
        ? slot : NULL;
}

static VkDeviceSize rv_align_up(VkDeviceSize value, VkDeviceSize alignment)
{
    return (value + alignment - 1) & ~(alignment - 1);
}

static rhi_result_t rv_allocate_memory(rv_t *vk, const VkMemoryRequirements *requirements,
                                      VkBuffer buffer, VkImage image,
                                      VkMemoryPropertyFlags required,
                                      VkMemoryPropertyFlags preferred,
                                      VkDeviceMemory *memory, VkBool32 *coherent)
{
    const VkPhysicalDeviceMemoryProperties *props = &vk->memory_properties;
    uint32_t index, selected = VK_MAX_MEMORY_TYPES;
    VkMemoryDedicatedAllocateInfo dedicated = {0};
    VkMemoryAllocateInfo allocate = {0};
    VkDeviceMemory native_memory;
    VkResult result;
    for (index = 0; index < props->memoryTypeCount; ++index) {
        VkMemoryPropertyFlags flags = props->memoryTypes[index].propertyFlags;
        if (!(requirements->memoryTypeBits & (UINT32_C(1) << index)) ||
            (flags & required) != required)
            continue;
        if ((flags & preferred) == preferred) {
            selected = index;
            break;
        }
        if (selected == VK_MAX_MEMORY_TYPES)
            selected = index;
    }
    if (selected == VK_MAX_MEMORY_TYPES)
        return RHI_ERROR_UNSUPPORTED;
    if (coherent != NULL)
        *coherent = (props->memoryTypes[selected].propertyFlags &
                     VK_MEMORY_PROPERTY_HOST_COHERENT_BIT) != 0;
    dedicated.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
    dedicated.buffer = buffer;
    dedicated.image = image;
    allocate.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    allocate.pNext = &dedicated;
    allocate.allocationSize = requirements->size;
    allocate.memoryTypeIndex = selected;
    result = vkAllocateMemory(vk->device, &allocate, NULL, &native_memory);
    if (result == VK_SUCCESS)
        *memory = native_memory;
    return rv_vk_result(vk, result, "vkAllocateMemory");
}

static void rv_free_mapped_buffer(rv_t *vk, rv_mapped_buffer_t *buffer)
{
    if (buffer->data != NULL)
        vkUnmapMemory(vk->device, buffer->memory);
    if (buffer->buffer)
        vkDestroyBuffer(vk->device, buffer->buffer, NULL);
    if (buffer->memory)
        vkFreeMemory(vk->device, buffer->memory, NULL);
    memset(buffer, 0, sizeof(*buffer));
}

static rhi_result_t rv_make_mapped_buffer(rv_t *vk, VkDeviceSize size, VkBufferUsageFlags usage,
                                         rv_mapped_buffer_t *buffer)
{
    VkBufferCreateInfo create = {0};
    VkMemoryRequirements requirements;
    VkBuffer handle;
    void *mapped;
    rhi_result_t result;
    create.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
    create.size = size;
    create.usage = usage;
    create.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    result = rv_vk_result(vk, vkCreateBuffer(vk->device, &create, NULL, &handle),
                          "vkCreateBuffer");
    if (result != RHI_OK)
        return result;
    buffer->buffer = handle;
    vkGetBufferMemoryRequirements(vk->device, buffer->buffer, &requirements);
    result = rv_allocate_memory(vk, &requirements, buffer->buffer, VK_NULL_HANDLE,
                                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
                                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
                                &buffer->memory, &buffer->coherent);
    if (result == RHI_OK)
        result = rv_vk_result(vk, vkBindBufferMemory(vk->device, buffer->buffer, buffer->memory, 0),
                              "vkBindBufferMemory");
    if (result == RHI_OK)
        result = rv_vk_result(vk, vkMapMemory(vk->device, buffer->memory, 0, VK_WHOLE_SIZE, 0,
                                            &mapped),
                              "vkMapMemory");
    if (result == RHI_OK)
        buffer->data = mapped;
    else
        rv_free_mapped_buffer(vk, buffer);
    return result;
}

static rhi_result_t rv_flush_buffer(rv_t *vk, const rv_mapped_buffer_t *buffer,
                                    VkDeviceSize offset, VkDeviceSize size)
{
    VkMappedMemoryRange range = {0};
    if (buffer->coherent)
        return RHI_OK;
    range.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE;
    range.memory = buffer->memory;
    range.offset = offset;
    range.size = size;
    return rv_vk_result(vk, vkFlushMappedMemoryRanges(vk->device, 1, &range),
                        "vkFlushMappedMemoryRanges");
}

static void rv_write_heap(rv_t *vk, uint32_t type, uint32_t slot,
                          const VkDescriptorBufferInfo *buffer, const VkDescriptorImageInfo *image)
{
    VkWriteDescriptorSet write = {0};
    if (!vk->bindless)
        return;
    write.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
    write.dstSet = vk->resources.set;
    write.dstBinding = type;
    write.dstArrayElement = slot;
    write.descriptorCount = 1;
    write.descriptorType = rv_descriptor_types[type];
    write.pBufferInfo = buffer;
    write.pImageInfo = image;
    vkUpdateDescriptorSets(vk->device, 1, &write, 0, NULL);
}

static rhi_result_t rv_create_heap(rv_t *vk)
{
    const uint32_t counts[] = {RV_BUFFER_CAPACITY, RV_TEXTURE_CAPACITY, RV_SAMPLER_CAPACITY};
    VkDescriptorSetLayoutBinding bindings[3] = {{0}};
    VkDescriptorBindingFlags flags[3];
    VkDescriptorPoolSize sizes[3];
    VkDescriptorSetLayoutBindingFlagsCreateInfo layout_flags = {0};
    VkDescriptorSetLayoutCreateInfo layout = {0};
    VkDescriptorPoolCreateInfo pool = {0};
    VkDescriptorSetAllocateInfo allocate = {0};
    VkDescriptorSetLayoutSupport support = {0};
    VkDescriptorSetLayout native_layout;
    VkDescriptorPool native_pool;
    VkDescriptorSet native_set;
    rv_resources_t *resources = &vk->resources;
    uint32_t i;
    rhi_result_t result;
    for (i = 0; i < 3; ++i) {
        bindings[i].binding = i;
        bindings[i].descriptorType = rv_descriptor_types[i];
        bindings[i].descriptorCount = counts[i];
        bindings[i].stageFlags = rv_graphics_stages(vk);
        flags[i] = VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT |
                   VK_DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT |
                   VK_DESCRIPTOR_BINDING_UPDATE_UNUSED_WHILE_PENDING_BIT;
        sizes[i].type = rv_descriptor_types[i];
        sizes[i].descriptorCount = counts[i];
    }
    layout_flags.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO;
    layout_flags.bindingCount = 3;
    layout_flags.pBindingFlags = flags;
    layout.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO;
    layout.pNext = &layout_flags;
    layout.flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_UPDATE_AFTER_BIND_POOL_BIT;
    layout.bindingCount = 3;
    layout.pBindings = bindings;
    support.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_SUPPORT;
    vkGetDescriptorSetLayoutSupport(vk->device, &layout, &support);
    if (!support.supported)
        return RHI_ERROR_UNSUPPORTED;
    result = rv_vk_result(vk, vkCreateDescriptorSetLayout(vk->device, &layout, NULL,
                                                         &native_layout),
                          "vkCreateDescriptorSetLayout (bindless)");
    if (result != RHI_OK)
        return result;
    resources->set_layout = native_layout;
    pool.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO;
    pool.flags = VK_DESCRIPTOR_POOL_CREATE_UPDATE_AFTER_BIND_BIT;
    pool.maxSets = 1;
    pool.poolSizeCount = 3;
    pool.pPoolSizes = sizes;
    result = rv_vk_result(vk, vkCreateDescriptorPool(vk->device, &pool, NULL,
                                                    &native_pool),
                          "vkCreateDescriptorPool (bindless)");
    if (result != RHI_OK)
        return result;
    resources->descriptor_pool = native_pool;
    allocate.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO;
    allocate.descriptorPool = resources->descriptor_pool;
    allocate.descriptorSetCount = 1;
    allocate.pSetLayouts = &resources->set_layout;
    result = rv_vk_result(vk, vkAllocateDescriptorSets(vk->device, &allocate, &native_set),
                          "vkAllocateDescriptorSets (bindless)");
    if (result == RHI_OK)
        resources->set = native_set;
    return result;
}

static void rv_drop_heap(rv_t *vk)
{
    rv_resources_t *resources = &vk->resources;
    if (resources->descriptor_pool)
        vkDestroyDescriptorPool(vk->device, resources->descriptor_pool, NULL);
    if (resources->set_layout)
        vkDestroyDescriptorSetLayout(vk->device, resources->set_layout, NULL);
    resources->descriptor_pool = VK_NULL_HANDLE;
    resources->set_layout = VK_NULL_HANDLE;
    resources->set = VK_NULL_HANDLE;
}

static rhi_result_t rv_append_fallback_pool(rv_t*vk,rv_frame_resources_t*frame)
{
    if(frame->descriptor_pool_count==frame->descriptor_pool_capacity){
        size_t capacity=frame->descriptor_pool_capacity?frame->descriptor_pool_capacity*2:1;
        if(capacity<frame->descriptor_pool_capacity||capacity>SIZE_MAX/sizeof(VkDescriptorPool))return RHI_ERROR_LIMIT;
        VkDescriptorPool*next=realloc(frame->descriptor_pools,capacity*sizeof *next);
        if(!next)return RHI_ERROR_OUT_OF_MEMORY;
        frame->descriptor_pools=next;frame->descriptor_pool_capacity=capacity;
    }
    VkDescriptorPoolSize sizes[3];
    VkDescriptorPoolCreateInfo pool = {0};
    uint32_t i;
    for (i = 0; i < 3; ++i) {
        sizes[i].type = rv_descriptor_types[i];
        sizes[i].descriptorCount = RV_FALLBACK_DRAWS * RHI_MAX_AUTO_BIND;
    }
    pool.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO;
    pool.maxSets = RV_FALLBACK_DRAWS;
    pool.poolSizeCount = 3;
    pool.pPoolSizes = sizes;
    VkDescriptorPool native_pool;
    rhi_result_t result=rv_vk_result(vk,vkCreateDescriptorPool(vk->device,&pool,NULL,&native_pool),
                                      "vkCreateDescriptorPool (fallback page)");
    if(result!=RHI_OK)return result;
    frame->descriptor_pools[frame->descriptor_pool_count++]=native_pool;
    return RHI_OK;
}
static rhi_result_t rv_create_fallback_pools(rv_t*vk)
{
    for(uint32_t i=0;i<RV_FRAME_COUNT;++i){
        rhi_result_t result=rv_append_fallback_pool(vk,&vk->frames[i].resources);
        if(result!=RHI_OK)return result;
    }
    return RHI_OK;
}
/* Allocation only grows descriptor pages, never resets or relocates
 * an already recorded descriptor. All pages are reclaimed by frame fence. */
static rhi_result_t rv_allocate_fallback_set(rv_t*vk,rv_frame_resources_t*frame,
                                             VkDescriptorSetLayout layout,VkDescriptorSet*out)
{
    if(frame->descriptor_sets_used==UINT32_MAX)return RHI_ERROR_LIMIT;
    for(;;){
        if(frame->descriptor_pool_sets==RV_FALLBACK_DRAWS){
            ++frame->descriptor_pool_cursor;frame->descriptor_pool_sets=0;
        }
        if(frame->descriptor_pool_cursor==frame->descriptor_pool_count){
            rhi_result_t status=rv_append_fallback_pool(vk,frame);
            if(status!=RHI_OK)return status;
        }
        const VkDescriptorSetAllocateInfo allocate={
            .sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            .descriptorPool=frame->descriptor_pools[frame->descriptor_pool_cursor],
            .descriptorSetCount=1,.pSetLayouts=&layout};
        VkResult native=vkAllocateDescriptorSets(vk->device,&allocate,out);
        if(native==VK_SUCCESS){++frame->descriptor_pool_sets;return RHI_OK;}
        if((native==VK_ERROR_OUT_OF_POOL_MEMORY||native==VK_ERROR_FRAGMENTED_POOL)&&frame->descriptor_pool_sets){
            /* A nonempty page may be fragmented; keep its existing sets. */
            frame->descriptor_pool_sets=RV_FALLBACK_DRAWS;continue;
        }
        return rv_vk_result(vk,native,"vkAllocateDescriptorSets (fallback page)");
    }
}

static rhi_result_t rv_init_resources(rv_t *vk)
{
    rv_resources_t *resources = &vk->resources;
    VkCommandPoolCreateInfo pool = {0};
    VkCommandBufferAllocateInfo allocate = {0};
    VkFenceCreateInfo fence = {0};
    VkCommandPool transfer_pool;
    VkCommandBuffer transfer_cmd;
    VkFence transfer_fence;
    rhi_result_t result;
    /* Separate the frames at atom boundaries so a flush never touches bytes
     * that another frame can still be reading. */
    resources->upload_alignment = vk->limits.minStorageBufferOffsetAlignment;
    if (resources->upload_alignment < vk->limits.nonCoherentAtomSize)
        resources->upload_alignment = vk->limits.nonCoherentAtomSize;
    if(resources->upload_alignment<4u)resources->upload_alignment=4u;
    if (resources->upload_alignment > SIZE_MAX / RV_FRAME_COUNT)
        return RHI_ERROR_LIMIT;
    resources->upload_stride = rv_align_up(RV_UPLOAD_BYTES, resources->upload_alignment);
    if (resources->upload_stride > SIZE_MAX / RV_FRAME_COUNT)
        return RHI_ERROR_LIMIT;
    if (vk->bindless) {
        result = rv_create_heap(vk);
        if (result != RHI_OK && result != RHI_ERROR_UNSUPPORTED)
            return result;
        if (result == RHI_ERROR_UNSUPPORTED) {
            rv_drop_heap(vk);
            rv_log(vk, "Vulkan descriptor heap layout unavailable; using auto-bind");
            vk->bindless = 0;
        }
    }
    result = vk->bindless ? RHI_OK : rv_create_fallback_pools(vk);
    if (result != RHI_OK)
        return result;
    result = rv_make_mapped_buffer(vk, resources->upload_stride * RV_FRAME_COUNT,
                                   VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT, &resources->upload_ring);
    if (result != RHI_OK)
        return result;
    pool.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
    pool.flags = VK_COMMAND_POOL_CREATE_TRANSIENT_BIT;
    pool.queueFamilyIndex = vk->graphics_family;
    result = rv_vk_result(vk, vkCreateCommandPool(vk->device, &pool, NULL,
                                                  &transfer_pool),
                          "vkCreateCommandPool (upload)");
    if (result != RHI_OK)
        return result;
    resources->transfer_pool = transfer_pool;
    allocate.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    allocate.commandPool = resources->transfer_pool;
    allocate.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    allocate.commandBufferCount = 1;
    result = rv_vk_result(vk, vkAllocateCommandBuffers(vk->device, &allocate,
                                                       &transfer_cmd),
                          "vkAllocateCommandBuffers (upload)");
    if (result != RHI_OK)
        return result;
    resources->transfer_cmd = transfer_cmd;
    fence.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
    result = rv_vk_result(vk, vkCreateFence(vk->device, &fence, NULL, &transfer_fence),
                          "vkCreateFence (upload)");
    if (result == RHI_OK)
        resources->transfer_fence = transfer_fence;
    return result;
}

static rhi_result_t rv_reset_frame_resources(rv_t *vk)
{
    rv_frame_resources_t *frame = &vk->frames[vk->frame_index].resources;
    const uint32_t first = rv_first_frame_buffer_slot(vk->frame_index);
    uint32_t i;
    /* Invalidate the old handles without discarding each slot's generation. */
    for (i = 0; i < frame->upload_slots_used; ++i)
        vk->resources.buffers[first + i].buffer = VK_NULL_HANDLE;
    frame->upload_slots_used = 0;
    frame->upload_cursor = 0;
    for(i=0;i<frame->upload_page_count;++i)
        frame->upload_pages[i].cursor=0;
    /* Only the fence-complete frame's pages may be reset. Pages never
     * migrate to another frame slot. Reset every retained page so recovery
     * after a backend error never leaves stale descriptor bookkeeping. */
    for(size_t page=0;page<frame->descriptor_pool_count;++page){
        rhi_result_t status=rv_vk_result(vk,vkResetDescriptorPool(vk->device,frame->descriptor_pools[page],0),
                                           "vkResetDescriptorPool (frame page)");
        if(status!=RHI_OK)return status;
    }
    frame->descriptor_sets_used=0;frame->descriptor_pool_cursor=0;frame->descriptor_pool_sets=0;
    if(frame->fallback_cache)memset(frame->fallback_cache,0,frame->fallback_cache_capacity*sizeof *frame->fallback_cache);
    return RHI_OK;
}

static void rv_drop_buffer(rv_t *vk, rv_buffer_t *slot)
{
    if (slot->buffer)
        vkDestroyBuffer(vk->device, slot->buffer, NULL);
    if (slot->memory)
        vkFreeMemory(vk->device, slot->memory, NULL);
    slot->buffer = VK_NULL_HANDLE;
    slot->memory = VK_NULL_HANDLE;
    slot->retire_mask = 0;
    slot->compact_owner=0;slot->compact_epoch=0;
    if(slot->access){slot->generation=slot->ordinary_generation;slot->access=0;slot->ordinary_generation=0;}
}

static void rv_drop_resident(rv_t *vk,rv_resident_t *slot)
{
    if(slot->pipeline)vkDestroyPipeline(vk->device,slot->pipeline,NULL);
    if(slot->layout)vkDestroyPipelineLayout(vk->device,slot->layout,NULL);
    if(slot->pool)vkDestroyDescriptorPool(vk->device,slot->pool,NULL);
    if(slot->bindings)vkDestroyDescriptorSetLayout(vk->device,slot->bindings,NULL);
    memset(slot,0,sizeof *slot);
}

static void rv_drop_compact(rv_t *vk,rv_compact_plan_t *plan)
{
    for(uint32_t i=0;i<3;++i){
        rv_compact_stage_t *stage=&plan->stages[i];
        if(stage->pipeline)vkDestroyPipeline(vk->device,stage->pipeline,NULL);
        if(stage->layout)vkDestroyPipelineLayout(vk->device,stage->layout,NULL);
        if(stage->pool)vkDestroyDescriptorPool(vk->device,stage->pool,NULL);
        if(stage->bindings)vkDestroyDescriptorSetLayout(vk->device,stage->bindings,NULL);
    }
    for(uint32_t i=0;i<RV_FRAME_COUNT;++i){
        rv_drop_buffer(vk,&plan->frames[i].counts);
        rv_drop_buffer(vk,&plan->frames[i].offsets);
        rv_drop_buffer(vk,&plan->frames[i].args);
    }
    memset(plan,0,sizeof *plan);
}

static void rv_drop_texture(rv_t *vk, rv_texture_t *slot)
{
    if (slot->view)
        vkDestroyImageView(vk->device, slot->view, NULL);
    if (slot->image)
        vkDestroyImage(vk->device, slot->image, NULL);
    if (slot->memory)
        vkFreeMemory(vk->device, slot->memory, NULL);
    slot->view = VK_NULL_HANDLE;
    slot->image = VK_NULL_HANDLE;
    slot->memory = VK_NULL_HANDLE;
    slot->depth_owner = NULL;
    slot->color_owner = NULL;
    slot->retire_mask = 0;
}

static void rv_drop_sampler(rv_t *vk, rv_sampler_t *slot)
{
    if (slot->sampler)
        vkDestroySampler(vk->device, slot->sampler, NULL);
    slot->sampler = VK_NULL_HANDLE;
    slot->retire_mask = 0;
}

static void rv_drop_pipeline(rv_t *vk, rv_pipeline_t *slot)
{
    if (slot->pipeline)
        vkDestroyPipeline(vk->device, slot->pipeline, NULL);
    if (slot->layout)
        vkDestroyPipelineLayout(vk->device, slot->layout, NULL);
    if (slot->set_layout)
        vkDestroyDescriptorSetLayout(vk->device, slot->set_layout, NULL);
    slot->pipeline = VK_NULL_HANDLE;
    slot->layout = VK_NULL_HANDLE;
    slot->set_layout = VK_NULL_HANDLE;
    slot->retire_mask = 0;
}

/* A logically retired resource keeps its native allocation and descriptor
 * until every frame that could reference it has completed. */
static void rv_reap_target_frame(rv_t *vk,uint32_t frame_index);
static void rv_reap_resource_frame(rv_t *vk,uint32_t frame_index)
{
    rv_resources_t *resources=&vk->resources;
    const uint32_t completed=1u<<frame_index;
    if(resources->retired_buffers)for(uint32_t i=0;i<RV_PERSISTENT_BUFFER_CAPACITY;++i){
        rv_buffer_t *slot=&resources->buffers[i];
        if(!(slot->retire_mask&completed))continue;
        slot->retire_mask&=~completed;
        if(!slot->retire_mask){
            rv_drop_buffer(vk,slot);
            if(!--resources->retired_buffers)break;
        }
    }
    if(resources->retired_textures)for(uint32_t i=0;i<RV_TEXTURE_CAPACITY;++i){
        rv_texture_t *slot=&resources->textures[i];
        if(!(slot->retire_mask&completed))continue;
        slot->retire_mask&=~completed;
        if(!slot->retire_mask){
            rv_drop_texture(vk,slot);
            if(!--resources->retired_textures)break;
        }
    }
    if(resources->retired_samplers)for(uint32_t i=0;i<RV_SAMPLER_CAPACITY;++i){
        rv_sampler_t *slot=&resources->samplers[i];
        if(!(slot->retire_mask&completed))continue;
        slot->retire_mask&=~completed;
        if(!slot->retire_mask){
            rv_drop_sampler(vk,slot);
            if(!--resources->retired_samplers)break;
        }
    }
    if(resources->retired_pipelines)for(uint32_t i=0;i<RV_PIPELINE_CAPACITY;++i){
        rv_pipeline_t *slot=&resources->pipelines[i];
        if(!(slot->retire_mask&completed))continue;
        slot->retire_mask&=~completed;
        if(!slot->retire_mask){
            rv_drop_pipeline(vk,slot);
            if(!--resources->retired_pipelines)break;
        }
    }
    if(resources->retired_targets)rv_reap_target_frame(vk,frame_index);
    if(vk->retired_resident)for(uint32_t i=0;i<RV_RESIDENT_PIPELINES;++i){
        rv_resident_t *slot=&vk->resident[i];if(!(slot->retire_mask&completed))continue;
        slot->retire_mask&=~completed;if(!slot->retire_mask){rv_drop_resident(vk,slot);if(!--vk->retired_resident)break;}
    }
    if(vk->retired_compact)for(uint32_t i=0;i<RV_COMPACT_PLANS;++i){
        rv_compact_plan_t *plan=&vk->compact[i];if(!(plan->retire_mask&completed))continue;
        plan->retire_mask&=~completed;if(!plan->retire_mask){rv_drop_compact(vk,plan);if(!--vk->retired_compact)break;}
    }
}

static rhi_result_t rv_poll_resource_frames(rv_t *vk,uint32_t *pending)
{
    *pending=0;
    // Graphics fences do not prove completion of an unresolved transfer.
    // A terminal device must not release any slots against those fences.
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    for(uint32_t i=0;i<RV_FRAME_COUNT;++i){
        VkResult result=vkGetFenceStatus(vk->device,vk->frames[i].fence);
        if(result==VK_SUCCESS)rv_reap_resource_frame(vk,i);
        else if(result==VK_NOT_READY)*pending|=1u<<i;
        else {vk->failed=1;return rv_vk_result(vk,result,"vkGetFenceStatus (resource retirement)");}
    }
    return RHI_OK;
}

static void rv_destroy_resources(rv_t *vk)
{
    rv_resources_t *resources = &vk->resources;
    uint32_t i;
    for (i = 0; i < RV_FRAME_COUNT; ++i) {
        rv_frame_resources_t *frame=&vk->frames[i].resources;
        for(size_t page=0;page<frame->descriptor_pool_count;++page)
            vkDestroyDescriptorPool(vk->device,frame->descriptor_pools[page],NULL);
        free(frame->descriptor_pools);free(frame->fallback_cache);
        for(uint32_t j=0;j<frame->upload_page_count;++j)
            rv_free_mapped_buffer(vk,&frame->upload_pages[j].allocation);
    }
    if (resources->transfer_pool)
        vkDestroyCommandPool(vk->device, resources->transfer_pool, NULL);
    if (resources->transfer_fence)
        vkDestroyFence(vk->device, resources->transfer_fence, NULL);
    for (i = 0; i < RV_PIPELINE_CAPACITY; ++i)
        rv_drop_pipeline(vk, &resources->pipelines[i]);
    for (i = 0; i < RV_SAMPLER_CAPACITY; ++i)
        rv_drop_sampler(vk, &resources->samplers[i]);
    for (i = 0; i < RV_TEXTURE_CAPACITY; ++i)
        rv_drop_texture(vk, &resources->textures[i]);
    for (i = 0; i < RV_PERSISTENT_BUFFER_CAPACITY; ++i)
        rv_drop_buffer(vk, &resources->buffers[i]);
    for(i=0;i<RV_RESIDENT_PIPELINES;++i)rv_drop_resident(vk,&vk->resident[i]);
    for(i=0;i<RV_COMPACT_PLANS;++i)rv_drop_compact(vk,&vk->compact[i]);
    rv_drop_buffer(vk,&resources->transfer_buffer);
    rv_free_mapped_buffer(vk, &resources->transfer_staging);
    rv_drop_texture(vk, &resources->transfer_texture);
    rv_free_mapped_buffer(vk, &resources->upload_ring);
    rv_drop_heap(vk);
}

static rhi_result_t rv_create_buffer(void *state, const rhi_buffer_desc_t *desc, rhi_buffer_t *out)
{
    rv_t *vk = state;
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_buffer_t *slot;
    rv_mapped_buffer_t allocation = {0};
    VkDescriptorBufferInfo info;
    rhi_result_t result;
    uint32_t index;
    if(vk->resources.retired_buffers){
        uint32_t pending;
        result=rv_poll_resource_frames(vk,&pending);
        if(result!=RHI_OK)return result;
    }
    if (desc->size > vk->limits.maxStorageBufferRange)
        return RHI_ERROR_LIMIT;
    for (index = 0; index < RV_PERSISTENT_BUFFER_CAPACITY; ++index) {
        slot = &vk->resources.buffers[index];
        if (!slot->buffer && slot->generation < RV_ORDINARY_GENERATION_MAX)
            break;
    }
    if (index == RV_PERSISTENT_BUFFER_CAPACITY)
        return RHI_ERROR_LIMIT;
    slot = &vk->resources.buffers[index];
    result = rv_make_mapped_buffer(vk, desc->size, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, &allocation);
    if (result != RHI_OK)
        return result;
    if (desc->data)
        memcpy(allocation.data, desc->data, desc->size);
    else
        memset(allocation.data, 0, desc->size);
    result = rv_flush_buffer(vk, &allocation, 0, VK_WHOLE_SIZE);
    if (result != RHI_OK) {
        rv_free_mapped_buffer(vk, &allocation);
        return result;
    }
    vkUnmapMemory(vk->device, allocation.memory);
    slot->buffer = allocation.buffer;
    slot->memory = allocation.memory;
    slot->size = desc->size;
    slot->offset = 0;
    info.buffer = slot->buffer;
    info.offset = slot->offset;
    info.range = slot->size;
    rv_write_heap(vk, RHI_RESOURCE_BUFFER, index, &info, NULL);
    *out = rv_make_handle(++slot->generation, RHI_RESOURCE_BUFFER, index);
    return RHI_OK;
}

/* Mapped staging slices do not inherently consume a bindless descriptor.
 * The upload-buffer route adds one; buffer copies use the bytes directly. */
static rhi_result_t rv_stage_upload(rv_t *vk,const void *data,size_t size,VkBuffer *out_buffer,VkDeviceSize *out_offset)
{
    rv_resources_t *resources=&vk->resources;
    rv_frame_resources_t *frame=&vk->frames[vk->frame_index].resources;
    VkDeviceSize start,offset,*cursor;
    rv_mapped_buffer_t *allocation;
    rhi_result_t result;
    const VkDeviceSize alignment=resources->upload_alignment;
    if(!alignment||size>SIZE_MAX-(alignment-1))return RHI_ERROR_LIMIT;
    const VkDeviceSize required=rv_align_up(size,alignment);
    start=rv_align_up(frame->upload_cursor,alignment);
    if(start<RV_UPLOAD_BYTES&&required<=resources->upload_stride-start){
        allocation=&resources->upload_ring;
        offset=vk->frame_index*resources->upload_stride+start;
        cursor=&frame->upload_cursor;
    }else{
        rv_upload_page_t *page=NULL;
        /* First fit in the retained per-frame pages. Allocation and
         * descriptor capacity are independent; don't move already-bound
         * GPU data or overwrite bytes from pending work. */
        for(uint32_t i=0;i<frame->upload_page_count;++i){
            rv_upload_page_t *candidate=&frame->upload_pages[i];
            VkDeviceSize pos=rv_align_up(candidate->cursor,alignment);
            if(pos<=candidate->capacity&&required<=candidate->capacity-pos){
                page=candidate;break;
            }
        }
        if(!page){
            /* An unused smaller page can be replaced once this slot's fence
             * has completed. Never discard a page used by this recording. */
            for(uint32_t i=0;i<frame->upload_page_count;++i){
                rv_upload_page_t *candidate=&frame->upload_pages[i];
                if(!candidate->cursor&&(!page||candidate->capacity<page->capacity))
                    page=candidate;
            }
            const uint32_t append=page==NULL;
            if(append){
                if(frame->upload_page_count==RV_FRAME_BUFFER_CAPACITY)return RHI_ERROR_LIMIT;
                page=&frame->upload_pages[frame->upload_page_count];
            }
            const VkDeviceSize capacity=required>resources->upload_stride?required:resources->upload_stride;
            rv_mapped_buffer_t replacement={0};
            result=rv_make_mapped_buffer(vk,capacity,VK_BUFFER_USAGE_STORAGE_BUFFER_BIT|VK_BUFFER_USAGE_INDEX_BUFFER_BIT|VK_BUFFER_USAGE_TRANSFER_SRC_BIT,&replacement);
            if(result!=RHI_OK)return result;
            if(!append)rv_free_mapped_buffer(vk,&page->allocation);
            page->allocation=replacement;
            page->capacity=capacity;
            page->cursor=0;
            if(append)++frame->upload_page_count;
        }
        allocation=&page->allocation;
        start=rv_align_up(page->cursor,alignment);
        offset=start;
        cursor=&page->cursor;
    }
    memcpy((unsigned char*)allocation->data+(size_t)offset,data,size);
    result=rv_flush_buffer(vk,allocation,offset,required);
    if(result!=RHI_OK)return result;

    *cursor=start+required;
    *out_buffer=allocation->buffer;
    *out_offset=offset;
    return RHI_OK;
}

static rhi_result_t rv_upload_buffer(void *state,const void *data,size_t size,rhi_buffer_t *out)
{
    rv_t *vk=state;
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_resources_t *resources=&vk->resources;
    rv_frame_resources_t *frame=&vk->frames[vk->frame_index].resources;
    const uint32_t first=rv_first_frame_buffer_slot(vk->frame_index);
    VkBuffer buffer;
    VkDeviceSize offset;
    VkDescriptorBufferInfo info;
    rv_buffer_t *slot;
    rhi_result_t result;
    uint32_t index;
    if(size>vk->limits.maxStorageBufferRange)return RHI_ERROR_LIMIT;
    for(index=first+frame->upload_slots_used;index<first+RV_FRAME_BUFFER_CAPACITY;++index){
        if(resources->buffers[index].generation<RV_MAX_GENERATION)break;
    }
    if(index==first+RV_FRAME_BUFFER_CAPACITY)return RHI_ERROR_LIMIT;
    result=rv_stage_upload(vk,data,size,&buffer,&offset);
    if(result!=RHI_OK)return result;
    slot=&resources->buffers[index];
    slot->buffer=buffer;
    slot->offset=offset;
    slot->size=size;
    info.buffer=buffer;
    info.offset=offset;
    info.range=size;
    rv_write_heap(vk,RHI_RESOURCE_BUFFER,index,&info,NULL);
    frame->upload_slots_used=index-first+1;
    *out=rv_make_handle(++slot->generation,RHI_RESOURCE_BUFFER,index);
    return RHI_OK;
}

/* Encode the copy on the same GPU queue as graphics. A range-specific
 * dependency orders old shader/index reads, the transfer, and future reads.
 * Neither old commands nor the host can overwrite the same in-flight bytes. */
static rhi_result_t rv_update_buffer(void *state,rhi_buffer_t handle,size_t offset,const void *data,size_t size)
{
    rv_t *vk=state;
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_buffer_t *slot=rv_find_buffer(vk,handle);
    VkBuffer staging;
    VkDeviceSize source_offset;
    VkBufferMemoryBarrier2 barrier={0};
    VkDependencyInfo dependency={0};
    VkBufferCopy region;
    rhi_result_t result;
    if(!slot||(handle&RHI_HANDLE_SLOT_MASK)>=RV_PERSISTENT_BUFFER_CAPACITY)return RHI_ERROR_INVALID_HANDLE;
    if((offset&3u)||(size&3u)||offset>slot->size||size>slot->size-offset)return RHI_ERROR_INVALID_ARGUMENT;
    result=rv_stage_upload(vk,data,size,&staging,&source_offset);
    if(result!=RHI_OK)return result;
    VkCommandBuffer cmd=vk->frames[vk->frame_index].cmd;
    barrier.sType=VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2;
    barrier.srcStageMask=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    barrier.srcAccessMask=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT;
    barrier.dstStageMask=VK_PIPELINE_STAGE_2_COPY_BIT;
    barrier.dstAccessMask=VK_ACCESS_2_TRANSFER_WRITE_BIT;
    barrier.srcQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED;
    barrier.buffer=slot->buffer;
    barrier.offset=offset;
    barrier.size=size;
    dependency.sType=VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.bufferMemoryBarrierCount=1;
    dependency.pBufferMemoryBarriers=&barrier;
    vkCmdPipelineBarrier2(cmd,&dependency);
    region=(VkBufferCopy){source_offset,offset,size};
    vkCmdCopyBuffer(cmd,staging,slot->buffer,1,&region);
    barrier.srcStageMask=VK_PIPELINE_STAGE_2_COPY_BIT;
    barrier.srcAccessMask=VK_ACCESS_2_TRANSFER_WRITE_BIT;
    barrier.dstStageMask=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    barrier.dstAccessMask=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT;
    vkCmdPipelineBarrier2(cmd,&dependency);
    slot->compact_owner=0;slot->compact_epoch=0;
    return RHI_OK;
}

static void rv_texture_barrier(VkCommandBuffer cmd, VkImage image, uint32_t levels, VkBool32 to_shader)
{
    VkImageMemoryBarrier2 barrier = {0};
    VkDependencyInfo dependency = {0};
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    barrier.srcStageMask = to_shader ? VK_PIPELINE_STAGE_2_COPY_BIT : VK_PIPELINE_STAGE_2_NONE;
    barrier.srcAccessMask = to_shader ? VK_ACCESS_2_TRANSFER_WRITE_BIT : VK_ACCESS_2_NONE;
    barrier.dstStageMask = to_shader ? VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT
                                     : VK_PIPELINE_STAGE_2_COPY_BIT;
    barrier.dstAccessMask = to_shader ? VK_ACCESS_2_SHADER_SAMPLED_READ_BIT
                                      : VK_ACCESS_2_TRANSFER_WRITE_BIT;
    barrier.oldLayout = to_shader ? VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL
                                  : VK_IMAGE_LAYOUT_UNDEFINED;
    barrier.newLayout = to_shader ? VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                                  : VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    barrier.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.subresourceRange.levelCount = levels;
    barrier.subresourceRange.layerCount = 1;
    dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.imageMemoryBarrierCount = 1;
    dependency.pImageMemoryBarriers = &barrier;
    vkCmdPipelineBarrier2(cmd, &dependency);
}

static rhi_result_t rv_transfer_texture(rv_t *vk, VkBuffer staging, VkImage image,
                                       const rhi_texture_level_t *layout, uint32_t levels)
{
    rv_resources_t *resources = &vk->resources;
    VkCommandBuffer cmd = resources->transfer_cmd;
    VkCommandBufferBeginInfo begin = {0};
    VkBufferImageCopy regions[RHI_MAX_TEXTURE_LEVELS] = {{0}};
    VkCommandBufferSubmitInfo command = {0};
    VkSubmitInfo2 submit = {0};
    VkResult result;
    uint32_t level;
    result = vkResetCommandPool(vk->device, resources->transfer_pool, 0);
    if (result != VK_SUCCESS)
        return rv_vk_result(vk, result, "vkResetCommandPool (upload)");
    begin.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    result = vkBeginCommandBuffer(cmd, &begin);
    if (result != VK_SUCCESS)
        return rv_vk_result(vk, result, "vkBeginCommandBuffer (upload)");
    rv_texture_barrier(cmd, image, levels, VK_FALSE);
    for (level = 0; level < levels; ++level) {
        VkBufferImageCopy *region = &regions[level];
        region->bufferOffset = layout[level].offset;
        region->imageSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        region->imageSubresource.mipLevel = level;
        region->imageSubresource.layerCount = 1;
        region->imageExtent = (VkExtent3D){layout[level].width, layout[level].height, 1};
    }
    vkCmdCopyBufferToImage(cmd, staging, image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, levels, regions);
    rv_texture_barrier(cmd, image, levels, VK_TRUE);
    result = vkEndCommandBuffer(cmd);
    if (result != VK_SUCCESS)
        return rv_vk_result(vk, result, "vkEndCommandBuffer (upload)");
    result = vkResetFences(vk->device, 1, &resources->transfer_fence);
    if (result != VK_SUCCESS)
        return rv_vk_result(vk, result, "vkResetFences (upload)");
    command.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
    command.commandBuffer = cmd;
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
    submit.commandBufferInfoCount = 1;
    submit.pCommandBufferInfos = &command;
    result = vkQueueSubmit2(vk->graphics_queue, 1, &submit, resources->transfer_fence);
    if (result != VK_SUCCESS)
        return rv_vk_result(vk, result, "vkQueueSubmit2 (upload)");
    do {
        result = vkWaitForFences(vk->device, 1, &resources->transfer_fence, VK_TRUE, UINT64_MAX);
    } while (result == VK_TIMEOUT);
    if (result != VK_SUCCESS && result != VK_ERROR_DEVICE_LOST) {
        VkResult idle = vkQueueWaitIdle(vk->graphics_queue);
        if (idle == VK_ERROR_DEVICE_LOST)
            result = idle;
        else if (idle != VK_SUCCESS)
            resources->transfer_pending = VK_TRUE;
    }
    return rv_vk_result(vk, result, "vkWaitForFences (upload)");
}

static rhi_result_t rv_create_texture_chain(void *state, uint32_t width, uint32_t height,
                                            uint32_t format, uint32_t levels, const void *data,
                                            size_t size, rhi_texture_t *out)
{
    static const VkFormat formats[] = {
        VK_FORMAT_R8G8B8A8_SRGB, VK_FORMAT_BC1_RGBA_SRGB_BLOCK, VK_FORMAT_BC3_SRGB_BLOCK, VK_FORMAT_R8G8B8A8_UNORM
    };
    rv_t *vk = state;
    rv_resources_t *resources = &vk->resources;
    rhi_texture_level_t layout[RHI_MAX_TEXTURE_LEVELS];
    VkImageFormatProperties format_limits;
    VkImageCreateInfo create = {0};
    VkImageViewCreateInfo view = {0};
    VkImage image;
    VkImageView image_view;
    VkMemoryRequirements requirements;
    VkDescriptorImageInfo info = {0};
    rv_mapped_buffer_t staging = {0};
    rv_texture_t *slot;
    size_t required;
    uint32_t index;
    rhi_result_t result;
    result = rhi_texture_chain_layout(width, height, format, levels, layout, &required);
    if (result != RHI_OK) return result;
    if (size != required) return RHI_ERROR_INVALID_ARGUMENT;
    if ((format == RHI_TEXTURE_BC1_SRGB || format == RHI_TEXTURE_BC3_SRGB) && !vk->bc_compression)
        return RHI_ERROR_UNSUPPORTED;
    if(vk->failed||resources->transfer_pending)return RHI_ERROR_BACKEND;
    if(vk->resources.retired_textures||vk->resources.retired_targets){
        uint32_t pending;
        result=rv_poll_resource_frames(vk,&pending);
        if(result!=RHI_OK)return result;
    }
    for (index = 0; index < RV_TEXTURE_CAPACITY; ++index) {
        slot = &resources->textures[index];
        if (!slot->view && slot->generation < RV_MAX_GENERATION)
            break;
    }
    if (index == RV_TEXTURE_CAPACITY)
        return RHI_ERROR_LIMIT;
    slot = &resources->textures[index];
    create.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    create.imageType = VK_IMAGE_TYPE_2D;
    create.format = formats[format];
    create.extent.width = width;
    create.extent.height = height;
    create.extent.depth = 1;
    create.mipLevels = levels;
    create.arrayLayers = 1;
    create.samples = VK_SAMPLE_COUNT_1_BIT;
    create.tiling = VK_IMAGE_TILING_OPTIMAL;
    create.usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    create.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    create.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    result = rv_vk_result(vk, vkGetPhysicalDeviceImageFormatProperties(vk->physical, create.format,
                          create.imageType, create.tiling, create.usage, create.flags, &format_limits),
                          "vkGetPhysicalDeviceImageFormatProperties");
    if (result != RHI_OK)
        return result;
    if (width > format_limits.maxExtent.width || height > format_limits.maxExtent.height ||
        levels > format_limits.maxMipLevels || size > format_limits.maxResourceSize)
        return RHI_ERROR_LIMIT;
    result = rv_vk_result(vk, vkCreateImage(vk->device, &create, NULL, &image),
                          "vkCreateImage (sampled)");
    if (result != RHI_OK)
        return result;
    slot->image = image;
    vkGetImageMemoryRequirements(vk->device, slot->image, &requirements);
    result = rv_allocate_memory(vk, &requirements, VK_NULL_HANDLE, slot->image, 0,
                                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &slot->memory, NULL);
    if (result != RHI_OK)
        goto fail;
    result = rv_vk_result(vk, vkBindImageMemory(vk->device, slot->image, slot->memory, 0),
                          "vkBindImageMemory");
    if (result != RHI_OK)
        goto fail;
    view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    view.image = slot->image;
    view.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view.format = create.format;
    view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    view.subresourceRange.levelCount = levels;
    view.subresourceRange.layerCount = 1;
    result = rv_vk_result(vk, vkCreateImageView(vk->device, &view, NULL, &image_view),
                          "vkCreateImageView (sampled)");
    if (result != RHI_OK)
        goto fail;
    slot->view = image_view;
    result = rv_make_mapped_buffer(vk, size, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, &staging);
    if (result != RHI_OK)
        goto fail;
    memcpy(staging.data, data, size);
    result = rv_flush_buffer(vk, &staging, 0, VK_WHOLE_SIZE);
    if (result == RHI_OK)
        result = rv_transfer_texture(vk, staging.buffer, slot->image, layout, levels);
    if (resources->transfer_pending) {
        vk->failed=1;
        /* Preserve the upload objects until we can establish completion. */
        resources->transfer_staging = staging;
        resources->transfer_texture = *slot;
        slot->image = VK_NULL_HANDLE;
        slot->view = VK_NULL_HANDLE;
        slot->memory = VK_NULL_HANDLE;
        return result;
    }
    rv_free_mapped_buffer(vk, &staging);
    if (result != RHI_OK)
        goto fail;
    info.imageView = slot->view;
    info.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    rv_write_heap(vk, RHI_RESOURCE_TEXTURE, index, NULL, &info);
    *out = rv_make_handle(++slot->generation, RHI_RESOURCE_TEXTURE, index);
    return RHI_OK;

fail:
    rv_drop_texture(vk, slot);
    return result;
}

static rhi_result_t rv_create_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{
    size_t size;
    rhi_result_t result = rhi_texture_chain_layout(desc->width, desc->height,
                                                    RHI_TEXTURE_RGBA8_SRGB, 1u, NULL, &size);
    if (result != RHI_OK) return result;
    return rv_create_texture_chain(state, desc->width, desc->height, RHI_TEXTURE_RGBA8_SRGB,
                                    1u, desc->rgba8, size, out);
}

static rhi_result_t rv_create_sampler(void *state, const rhi_sampler_desc_t *desc, rhi_sampler_t *out)
{
    rv_t *vk = state;
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    VkSamplerCreateInfo create = {0};
    VkDescriptorImageInfo info = {0};
    VkSampler sampler;
    rv_sampler_t *slot;
    uint32_t index;
    rhi_result_t result;
    if(vk->resources.retired_samplers){
        uint32_t pending;
        result=rv_poll_resource_frames(vk,&pending);
        if(result!=RHI_OK)return result;
    }
    for (index = 0; index < RV_SAMPLER_CAPACITY; ++index) {
        slot = &vk->resources.samplers[index];
        if (!slot->sampler && slot->generation < RV_MAX_GENERATION)
            break;
    }
    if (index == RV_SAMPLER_CAPACITY)
        return RHI_ERROR_LIMIT;
    slot = &vk->resources.samplers[index];
    create.sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO;
    create.magFilter = desc->filter == RHI_FILTER_LINEAR ? VK_FILTER_LINEAR : VK_FILTER_NEAREST;
    create.minFilter = create.magFilter;
    create.mipmapMode = desc->filter == RHI_FILTER_LINEAR
        ? VK_SAMPLER_MIPMAP_MODE_LINEAR : VK_SAMPLER_MIPMAP_MODE_NEAREST;
    create.maxLod = VK_LOD_CLAMP_NONE;
    create.addressModeU = desc->address == RHI_ADDRESS_CLAMP
        ? VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE : VK_SAMPLER_ADDRESS_MODE_REPEAT;
    create.addressModeV = create.addressModeU;
    create.addressModeW = create.addressModeU;
    result = rv_vk_result(vk, vkCreateSampler(vk->device, &create, NULL, &sampler),
                          "vkCreateSampler");
    if (result != RHI_OK)
        return result;
    slot->sampler = sampler;
    info.sampler = sampler;
    rv_write_heap(vk, RHI_RESOURCE_SAMPLER, index, NULL, &info);
    *out = rv_make_handle(++slot->generation, RHI_RESOURCE_SAMPLER, index);
    return RHI_OK;
}

static rhi_result_t rv_make_fallback_layout(rv_t *vk, const rhi_pipeline_desc_t *desc,
                                           VkDescriptorSetLayout *set_layout)
{
    const VkPhysicalDeviceLimits *limits = &vk->limits;
    VkDescriptorSetLayoutBinding bindings[RHI_MAX_AUTO_BIND] = {{0}};
    VkDescriptorSetLayoutCreateInfo layout = {0};
    VkDescriptorSetLayoutSupport support = {0};
    VkDescriptorSetLayout native_layout;
    VkResult result;
    uint32_t counts[3] = {0};
    uint32_t i;
    for (i = 0; i < desc->auto_bind_count; ++i) {
        const rhi_auto_bind_t *row = &desc->auto_bind[i];
        ++counts[row->resource_type];
        bindings[i].binding = row->slot;
        bindings[i].descriptorType = rv_descriptor_types[row->resource_type];
        bindings[i].descriptorCount = 1;
        bindings[i].stageFlags = rv_graphics_stages(vk);
    }
    if (counts[RHI_RESOURCE_BUFFER] > limits->maxPerStageDescriptorStorageBuffers ||
        counts[RHI_RESOURCE_BUFFER] > limits->maxDescriptorSetStorageBuffers ||
        counts[RHI_RESOURCE_TEXTURE] > limits->maxPerStageDescriptorSampledImages ||
        counts[RHI_RESOURCE_TEXTURE] > limits->maxDescriptorSetSampledImages ||
        counts[RHI_RESOURCE_SAMPLER] > limits->maxPerStageDescriptorSamplers ||
        counts[RHI_RESOURCE_SAMPLER] > limits->maxDescriptorSetSamplers ||
        desc->auto_bind_count > limits->maxPerStageResources)
        return RHI_ERROR_LIMIT;
    layout.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO;
    layout.bindingCount = desc->auto_bind_count;
    layout.pBindings = bindings;
    support.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_SUPPORT;
    vkGetDescriptorSetLayoutSupport(vk->device, &layout, &support);
    if (!support.supported)
        return RHI_ERROR_UNSUPPORTED;
    result = vkCreateDescriptorSetLayout(vk->device, &layout, NULL, &native_layout);
    if (result == VK_SUCCESS)
        *set_layout = native_layout;
    return rv_vk_result(vk, result, "vkCreateDescriptorSetLayout (fallback)");
}

static rhi_result_t rv_make_shader(rv_t *vk, const rhi_shader_desc_t *desc, VkShaderModule *module)
{
    const uint32_t *code = vk->bindless ? desc->bindless_spirv : desc->fallback_spirv;
    const size_t size = vk->bindless ? desc->bindless_size : desc->fallback_size;
    VkShaderModuleCreateInfo create = {0};
    VkShaderModule native_module;
    VkResult result;
    if (!code)
        return RHI_ERROR_UNSUPPORTED;
    if (size < 5u * sizeof(*code) || size % sizeof(*code) || (uintptr_t)code % sizeof(*code) ||
        code[0] != UINT32_C(0x07230203))
        return RHI_ERROR_INVALID_ARGUMENT;
    create.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    create.codeSize = size;
    create.pCode = code;
    result = vkCreateShaderModule(vk->device, &create, NULL, &native_module);
    if (result == VK_SUCCESS)
        *module = native_module;
    return rv_vk_result(vk, result, "vkCreateShaderModule");
}

static uint32_t rv_supports_r8_target(const rv_t *vk)
{
    VkFormatProperties features;
    VkImageFormatProperties limits;
    const VkFormatFeatureFlags required = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT |
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT |
        VK_FORMAT_FEATURE_TRANSFER_SRC_BIT;
    vkGetPhysicalDeviceFormatProperties(vk->physical, VK_FORMAT_R8_UNORM, &features);
    if ((features.optimalTilingFeatures & required) != required) return 0;
    return vkGetPhysicalDeviceImageFormatProperties(vk->physical, VK_FORMAT_R8_UNORM,
        VK_IMAGE_TYPE_2D, VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
        VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_SAMPLED_BIT, 0, &limits) == VK_SUCCESS &&
        (limits.sampleCounts & VK_SAMPLE_COUNT_1_BIT) && limits.maxExtent.width &&
        limits.maxExtent.height && limits.maxArrayLayers && limits.maxMipLevels;
}

/* Exactly the D32 image usage created by rv_create_depth_image(sampled=1).
 * No requirement for linear depth filtering: the intended reader uses texel loads. */
static uint32_t rv_supports_sampled_d32(const rv_t *vk)
{
    VkFormatProperties features;
    VkImageFormatProperties limits;
    const VkFormatFeatureFlags required = VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT |
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    if(vk->depth_format!=VK_FORMAT_D32_SFLOAT)return 0;
    vkGetPhysicalDeviceFormatProperties(vk->physical,VK_FORMAT_D32_SFLOAT,&features);
    if((features.optimalTilingFeatures&required)!=required)return 0;
    return vkGetPhysicalDeviceImageFormatProperties(vk->physical,VK_FORMAT_D32_SFLOAT,
        VK_IMAGE_TYPE_2D,VK_IMAGE_TILING_OPTIMAL,VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT |
        VK_IMAGE_USAGE_SAMPLED_BIT,0,&limits)==VK_SUCCESS &&
        (limits.sampleCounts&VK_SAMPLE_COUNT_1_BIT) && limits.maxExtent.width &&
        limits.maxExtent.height && limits.maxArrayLayers && limits.maxMipLevels;
}
static uint32_t rv_query_target_caps(const rv_t *vk)
{
    uint32_t caps=0;
    if(rv_supports_r8_target(vk))caps|=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_LOAD_PRESERVE;
    if(rv_supports_sampled_d32(vk))caps|=RHI_TARGET_CAP_DEPTH_ONLY_D32|RHI_TARGET_CAP_LOAD_PRESERVE;
    return caps;
}

static VkFormat rv_target_color_format(const rv_t*vk,uint32_t format)
{
    if(format==RHI_TARGET_FORMAT_R8_UNORM)
        return rv_supports_r8_target(vk)?VK_FORMAT_R8_UNORM:VK_FORMAT_UNDEFINED;
    if(format==RHI_TARGET_FORMAT_RGBA16_FLOAT)return VK_FORMAT_R16G16B16A16_SFLOAT;
    if(format==UINT32_MAX)return vk->surface_format;
    if(format==RHI_TARGET_FORMAT_RGBA8_SRGB&&
       (vk->surface_format==VK_FORMAT_R8G8B8A8_SRGB||vk->surface_format==VK_FORMAT_B8G8R8A8_SRGB))
        return vk->surface_format;
    if(format==RHI_TARGET_FORMAT_RGBA8_UNORM&&
       (vk->surface_format==VK_FORMAT_R8G8B8A8_UNORM||vk->surface_format==VK_FORMAT_B8G8R8A8_UNORM))
        return vk->surface_format;
    return VK_FORMAT_UNDEFINED;
}
static rhi_result_t rv_make_graphics_pipeline(rv_t *vk, VkShaderModule vertex,
                                              VkShaderModule fragment,
                                              const rhi_pipeline_desc_t *desc, rv_pipeline_t *slot,
                                              const rhi_raster_state_t *state)
{
    const VkDynamicState states[] = {VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR};
    VkPipelineRenderingCreateInfo rendering = {0};
    VkPipelineShaderStageCreateInfo shaders[2] = {{0}};
    VkPipelineVertexInputStateCreateInfo input = {0};
    VkPipelineInputAssemblyStateCreateInfo assembly = {0};
    VkPipelineViewportStateCreateInfo viewport = {0};
    VkPipelineRasterizationStateCreateInfo raster = {0};
    VkPipelineMultisampleStateCreateInfo samples = {0};
    VkPipelineDepthStencilStateCreateInfo depth = {0};
    VkPipelineColorBlendAttachmentState attachment = {0};
    VkPipelineColorBlendStateCreateInfo blend = {0};
    VkPipelineDynamicStateCreateInfo dynamic = {0};
    VkGraphicsPipelineCreateInfo create = {0};
    rendering.sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO;
    rendering.colorAttachmentCount = slot->depth_only ? 0u : 1u;
    rendering.pColorAttachmentFormats = slot->depth_only ? NULL : &slot->color_format;
    rendering.depthAttachmentFormat = slot->color_format == VK_FORMAT_R8_UNORM ?
        VK_FORMAT_UNDEFINED : vk->depth_format;
    shaders[0].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    shaders[0].stage = slot->mesh ? VK_SHADER_STAGE_MESH_BIT_EXT : VK_SHADER_STAGE_VERTEX_BIT;
    shaders[0].module = vertex;
    shaders[0].pName = "main";
    shaders[1].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    shaders[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
    shaders[1].module = fragment;
    shaders[1].pName = "main";
    input.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO;
    assembly.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO;
    assembly.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    viewport.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO;
    viewport.viewportCount = 1;
    viewport.scissorCount = 1;
    raster.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO;
    raster.polygonMode = VK_POLYGON_MODE_FILL;
    raster.cullMode = !state || state->cull_mode == RHI_CULL_NONE ? VK_CULL_MODE_NONE :
                      state->cull_mode == RHI_CULL_BACK ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_FRONT_BIT;
    raster.frontFace = state && state->front_face == RHI_FRONT_CW ?
                       VK_FRONT_FACE_CLOCKWISE : VK_FRONT_FACE_COUNTER_CLOCKWISE;
    raster.lineWidth = 1.f;
    samples.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO;
    samples.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    depth.sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO;
    static const VkCompareOp comparisons[] = {
        VK_COMPARE_OP_ALWAYS, VK_COMPARE_OP_LESS, VK_COMPARE_OP_LESS_OR_EQUAL,
        VK_COMPARE_OP_EQUAL, VK_COMPARE_OP_GREATER, VK_COMPARE_OP_GREATER_OR_EQUAL,
        VK_COMPARE_OP_NOT_EQUAL, VK_COMPARE_OP_ALWAYS
    };
    const uint32_t blend_mode = state ? state->blend_mode :
        desc->alpha_blend ? RHI_BLEND_STRAIGHT : RHI_BLEND_OPAQUE;
    depth.depthTestEnable = state ? state->depth_compare != RHI_DEPTH_OFF : desc->depth_test != 0;
    depth.depthWriteEnable = state ? state->depth_write != 0 : depth.depthTestEnable;
    depth.depthCompareOp = state ? comparisons[state->depth_compare] : VK_COMPARE_OP_LESS;
    attachment.colorWriteMask = slot->color_format == VK_FORMAT_R8_UNORM ? VK_COLOR_COMPONENT_R_BIT :
        VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    if (blend_mode != RHI_BLEND_OPAQUE) {
        VkFormatProperties properties;
        vkGetPhysicalDeviceFormatProperties(vk->physical, slot->color_format, &properties);
        if (!(properties.optimalTilingFeatures & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT))
            return RHI_ERROR_UNSUPPORTED;
        attachment.blendEnable = VK_TRUE;
        attachment.srcColorBlendFactor = blend_mode == RHI_BLEND_PREMULTIPLIED ?
            VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_SRC_ALPHA;
        attachment.dstColorBlendFactor = blend_mode == RHI_BLEND_ADDITIVE ?
            VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA;
        attachment.colorBlendOp = VK_BLEND_OP_ADD;
        attachment.srcAlphaBlendFactor = VK_BLEND_FACTOR_ONE;
        attachment.dstAlphaBlendFactor = blend_mode == RHI_BLEND_ADDITIVE ?
            VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA;
        attachment.alphaBlendOp = VK_BLEND_OP_ADD;
    }
    blend.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO;
    blend.attachmentCount = slot->depth_only ? 0u : 1u;
    blend.pAttachments = slot->depth_only ? NULL : &attachment;
    dynamic.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO;
    dynamic.dynamicStateCount = 2;
    dynamic.pDynamicStates = states;
    create.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO;
    create.pNext = &rendering;
    create.stageCount = 2;
    create.pStages = shaders;
    create.pVertexInputState = slot->mesh ? NULL : &input;
    create.pInputAssemblyState = slot->mesh ? NULL : &assembly;
    create.pViewportState = &viewport;
    create.pRasterizationState = &raster;
    create.pMultisampleState = &samples;
    create.pDepthStencilState = &depth;
    create.pColorBlendState = &blend;
    create.pDynamicState = &dynamic;
    create.layout = slot->layout;
    return rv_vk_result(vk, vkCreateGraphicsPipelines(vk->device, vk->pipeline_cache, 1, &create,
                                                      NULL, &slot->pipeline),
                        "vkCreateGraphicsPipelines");
}

static rhi_result_t rv_build_pipeline(void *state, const rhi_pipeline_desc_t *desc,
                                      rhi_pipeline_t *out, uint32_t mesh, const rhi_raster_state_t *raster,uint32_t target_format)
{
    rv_t *vk = state;
    if(vk->failed||vk->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(target_format==RHI_TARGET_FORMAT_R8_UNORM &&
       (mesh||!raster||raster->depth_compare!=RHI_DEPTH_OFF||raster->depth_write))
        return RHI_ERROR_INVALID_ARGUMENT;
    const uint32_t depth_only=target_format==RHI_TARGET_FORMAT_DEPTH_ONLY_D32;
    if(depth_only && (mesh||!raster||raster->depth_compare==RHI_DEPTH_OFF||raster->blend_mode!=RHI_BLEND_OPAQUE))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(depth_only && !(vk->target_caps&RHI_TARGET_CAP_DEPTH_ONLY_D32))return RHI_ERROR_UNSUPPORTED;
    VkDescriptorSetLayout set_layout = VK_NULL_HANDLE;
    VkPushConstantRange range = {0};
    VkPipelineLayoutCreateInfo layout = {0};
    VkPipelineLayout native_layout;
    VkShaderModule vertex = VK_NULL_HANDLE, fragment = VK_NULL_HANDLE;
    rv_pipeline_t *slot;
    rhi_result_t result;
    uint32_t index;
    if(vk->resources.retired_pipelines){
        uint32_t pending;
        result=rv_poll_resource_frames(vk,&pending);
        if(result!=RHI_OK)return result;
    }
    for (index = 0; index < RV_PIPELINE_CAPACITY; ++index) {
        slot = &vk->resources.pipelines[index];
        if (!slot->pipeline && slot->generation < RV_MAX_GENERATION)
            break;
    }
    if (index == RV_PIPELINE_CAPACITY)
        return RHI_ERROR_LIMIT;
    slot = &vk->resources.pipelines[index];
    slot->mesh = mesh;
    slot->depth_only = depth_only;
    slot->color_format=VK_FORMAT_UNDEFINED;
    if(!depth_only){
        slot->color_format=rv_target_color_format(vk,target_format);
        if(slot->color_format==VK_FORMAT_UNDEFINED)return RHI_ERROR_UNSUPPORTED;
        VkFormatProperties color_props;
        vkGetPhysicalDeviceFormatProperties(vk->physical,slot->color_format,&color_props);
        if(!(color_props.optimalTilingFeatures&VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT))return RHI_ERROR_UNSUPPORTED;
    }
    result = rv_make_shader(vk, &desc->vertex, &vertex);
    if (result != RHI_OK)
        goto done;
    result = rv_make_shader(vk, &desc->fragment, &fragment);
    if (result != RHI_OK)
        goto done;
    if (vk->bindless)
        set_layout = vk->resources.set_layout;
    else if (desc->auto_bind_count) {
        result = rv_make_fallback_layout(vk, desc, &slot->set_layout);
        if (result != RHI_OK)
            goto done;
        set_layout = slot->set_layout;
    }
    range.stageFlags = rv_graphics_stages(vk);
    range.size = desc->push_size;
    layout.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO;
    if (set_layout) {
        layout.setLayoutCount = 1;
        layout.pSetLayouts = &set_layout;
    }
    if (range.size) {
        layout.pushConstantRangeCount = 1;
        layout.pPushConstantRanges = &range;
    }
    result = rv_vk_result(vk, vkCreatePipelineLayout(vk->device, &layout, NULL, &native_layout),
                          "vkCreatePipelineLayout");
    if (result != RHI_OK)
        goto done;
    slot->layout = native_layout;
    result = rv_make_graphics_pipeline(vk, vertex, fragment, desc, slot, raster);
    if (result != RHI_OK)
        goto done;
    if (desc->auto_bind_count)
        memcpy(slot->auto_bind, desc->auto_bind, desc->auto_bind_count * sizeof(slot->auto_bind[0]));
    slot->auto_bind_count = desc->auto_bind_count;
    slot->push_size = desc->push_size;
    *out = rv_make_handle(++slot->generation, RV_KIND_PIPELINE, index);

done:
    if (fragment)
        vkDestroyShaderModule(vk->device, fragment, NULL);
    if (vertex)
        vkDestroyShaderModule(vk->device, vertex, NULL);
    if (result != RHI_OK)
        rv_drop_pipeline(vk, slot);
    return result;
}

static rhi_result_t rv_create_pipeline(void *state, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out)
{
    return rv_build_pipeline(state, desc, out, 0, NULL, UINT32_MAX);
}

static rhi_result_t rv_create_raster_pipeline(void *state, const rhi_pipeline_desc_t *desc,
                                              const rhi_raster_state_t *raster, rhi_pipeline_t *out)
{
    return rv_build_pipeline(state, desc, out, 0, raster, UINT32_MAX);
}

static rhi_result_t rv_create_target_raster_pipeline(void*state,const rhi_pipeline_desc_t*desc,
                                                    const rhi_raster_state_t*raster,uint32_t format,rhi_pipeline_t*out)
{
    return rv_build_pipeline(state,desc,out,0,raster,format);
}
static rhi_result_t rv_create_mesh(void *state, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out)
{
    rv_t *vk = state;
    if (!vk->mesh_enabled) return RHI_ERROR_UNSUPPORTED;
    return rv_build_pipeline(state, desc, out, 1, NULL, UINT32_MAX);
}

static rhi_result_t rv_destroy_buffer(void *state, rhi_buffer_t buffer)
{
    rv_t *vk = state;
    rv_buffer_t *slot = rv_find_buffer(vk, buffer);
    rhi_result_t result;
    uint32_t pending=0;
    if (!slot || (buffer & RHI_HANDLE_SLOT_MASK) >= RV_PERSISTENT_BUFFER_CAPACITY)
        return RHI_ERROR_INVALID_HANDLE;
    if(slot->access&&vk->frame_recording)return RHI_ERROR_INVALID_STATE;
    result=rv_poll_resource_frames(vk,&pending);
    if(result!=RHI_OK)return result;
    if(pending){
        slot->retire_mask=pending;
        ++vk->resources.retired_buffers;
    }else rv_drop_buffer(vk,slot);
    return RHI_OK;
}

static rhi_result_t rv_destroy_texture(void *state, rhi_texture_t texture)
{
    rv_t *vk = state;
    rv_texture_t *slot = rv_find_texture(vk, texture);
    uint32_t i;
    rhi_result_t result;
    if (!slot)
        return RHI_ERROR_INVALID_HANDLE;
    for (i = 0; i < RV_TARGET_CAPACITY; ++i) {
        if (vk->targets[i].texture == texture || vk->targets[i].depth_texture == texture)
            return RHI_ERROR_INVALID_STATE;
    }
    uint32_t pending=0;
    result=rv_poll_resource_frames(vk,&pending);
    if(result!=RHI_OK)return result;
    if(pending){
        slot->retire_mask=pending;
        ++vk->resources.retired_textures;
    }else rv_drop_texture(vk,slot);
    return RHI_OK;
}

static rhi_result_t rv_destroy_sampler(void *state, rhi_sampler_t sampler)
{
    rv_t *vk = state;
    rv_sampler_t *slot = rv_find_sampler(vk, sampler);
    rhi_result_t result;
    if (!slot)
        return RHI_ERROR_INVALID_HANDLE;
    uint32_t pending=0;
    result=rv_poll_resource_frames(vk,&pending);
    if(result!=RHI_OK)return result;
    if(pending){
        slot->retire_mask=pending;
        ++vk->resources.retired_samplers;
    }else rv_drop_sampler(vk,slot);
    return RHI_OK;
}

static rhi_result_t rv_destroy_pipeline(void *state, rhi_pipeline_t pipeline)
{
    rv_t *vk = state;
    rv_pipeline_t *slot = rv_find_pipeline(vk, pipeline);
    rhi_result_t result;
    if (!slot)
        return RHI_ERROR_INVALID_HANDLE;
    uint32_t pending=0;
    result=rv_poll_resource_frames(vk,&pending);
    if(result!=RHI_OK)return result;
    if(pending){
        slot->retire_mask=pending;
        ++vk->resources.retired_pipelines;
    }else rv_drop_pipeline(vk,slot);
    return RHI_OK;
}

enum {
    RV_SURFACE_MAINTENANCE_EXT = 1,
    RV_SURFACE_MAINTENANCE_KHR = 2
};

static int rv_has_extension(const VkExtensionProperties *properties, uint32_t count,
                            const char *name)
{
    uint32_t i;
    for (i = 0; i < count; ++i) {
        if (strcmp(properties[i].extensionName, name) == 0)
            return 1;
    }
    return 0;
}

static int rv_has_instance_extension(const char *layer, const char *name)
{
    uint32_t count = 0;
    VkExtensionProperties *properties;
    int found;
    if (vkEnumerateInstanceExtensionProperties(layer, &count, NULL) != VK_SUCCESS || !count)
        return 0;
    properties = calloc(count, sizeof(*properties));
    if (!properties)
        return 0;
    found = vkEnumerateInstanceExtensionProperties(layer, &count, properties) == VK_SUCCESS &&
            rv_has_extension(properties, count, name);
    free(properties);
    return found;
}

static int rv_has_layer(const char *name)
{
    uint32_t count = 0;
    uint32_t i;
    VkLayerProperties *properties;
    int found = 0;
    if (vkEnumerateInstanceLayerProperties(&count, NULL) != VK_SUCCESS || !count)
        return 0;
    properties = calloc(count, sizeof(*properties));
    if (!properties)
        return 0;
    if (vkEnumerateInstanceLayerProperties(&count, properties) == VK_SUCCESS) {
        for (i = 0; i < count; ++i) {
            if (strcmp(properties[i].layerName, name) == 0) {
                found = 1;
                break;
            }
        }
    }
    free(properties);
    return found;
}

static void rv_append_extension(const char **names, uint32_t *count, const char *name)
{
    uint32_t i;
    for (i = 0; i < *count; ++i) {
        if (strcmp(names[i], name) == 0)
            return;
    }
    names[*count] = name;
    ++*count;
}

static VKAPI_ATTR VkBool32 VKAPI_CALL rv_debug_message(
    VkDebugUtilsMessageSeverityFlagBitsEXT severity,
    VkDebugUtilsMessageTypeFlagsEXT types,
    const VkDebugUtilsMessengerCallbackDataEXT *event, void *user)
{
    rv_t *ctx = user;
    const char *kind = severity >= VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT
        ? "error" : "warning";
    char message[4096];
    (void)types;
    (void)snprintf(message, sizeof(message), "Vulkan validation %s: %s", kind, event->pMessage);
    rv_log(ctx, message);
    return VK_FALSE;
}

static rhi_result_t rv_create_instance(rv_t *ctx, const rhi_device_desc_t *desc)
{
    const char *validation_layer = "VK_LAYER_KHRONOS_validation";
    const char **extensions;
    uint32_t extension_count = 0;
    uint32_t i;
    uint32_t loader_version = 0;
    int validation = 0;
    int debug_utils = 0;
    VkResult result;
    VkApplicationInfo application = {0};
    VkInstanceCreateInfo info = {0};
    VkDebugUtilsMessengerCreateInfoEXT debug_info = {0};
    VkValidationFeaturesEXT validation_info = {0};
    VkValidationFeatureEnableEXT sync_validation =
        VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT;
    PFN_vkCreateDebugUtilsMessengerEXT create_debug;

    result = vkEnumerateInstanceVersion(&loader_version);
    if (result != VK_SUCCESS || loader_version < VK_API_VERSION_1_3) {
        rv_log(ctx, "Vulkan 1.3 loader required");
        return RHI_ERROR_UNSUPPORTED;
    }
    if (desc->surface.extension_count > UINT32_MAX - 8u ||
        (desc->surface.extension_count && !desc->surface.extensions))
        return RHI_ERROR_INVALID_ARGUMENT;
    extensions = calloc((size_t)desc->surface.extension_count + 8u, sizeof(*extensions));
    if (!extensions)
        return RHI_ERROR_OUT_OF_MEMORY;
    if (!ctx->headless)
        rv_append_extension(extensions, &extension_count, VK_KHR_SURFACE_EXTENSION_NAME);
    for (i = 0; i < desc->surface.extension_count; ++i) {
        if (!desc->surface.extensions[i]) {
            free(extensions);
            return RHI_ERROR_INVALID_ARGUMENT;
        }
        rv_append_extension(extensions, &extension_count, desc->surface.extensions[i]);
    }
#ifdef _WIN32
    if (!ctx->headless && !desc->surface.create)
        rv_append_extension(extensions, &extension_count, VK_KHR_WIN32_SURFACE_EXTENSION_NAME);
#endif
    info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    if (rv_has_instance_extension(NULL, VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME)) {
        rv_append_extension(extensions, &extension_count, VK_KHR_PORTABILITY_ENUMERATION_EXTENSION_NAME);
        info.flags |= VK_INSTANCE_CREATE_ENUMERATE_PORTABILITY_BIT_KHR;
    }
#ifdef VK_EXT_swapchain_maintenance1
    if (!ctx->headless && rv_has_instance_extension(NULL, VK_KHR_GET_SURFACE_CAPABILITIES_2_EXTENSION_NAME)) {
        if (rv_has_instance_extension(NULL, "VK_KHR_surface_maintenance1")) {
            rv_append_extension(extensions, &extension_count, "VK_KHR_surface_maintenance1");
            ctx->surface_maintenance |= RV_SURFACE_MAINTENANCE_KHR;
        }
        if (rv_has_instance_extension(NULL, "VK_EXT_surface_maintenance1")) {
            rv_append_extension(extensions, &extension_count, "VK_EXT_surface_maintenance1");
            ctx->surface_maintenance |= RV_SURFACE_MAINTENANCE_EXT;
        }
        if (ctx->surface_maintenance)
            rv_append_extension(extensions, &extension_count, VK_KHR_GET_SURFACE_CAPABILITIES_2_EXTENSION_NAME);
    }
#endif
    ctx->debug_enabled = (uint32_t)rv_has_instance_extension(NULL, VK_EXT_DEBUG_UTILS_EXTENSION_NAME);
    if (ctx->debug_enabled)
        rv_append_extension(extensions, &extension_count, VK_EXT_DEBUG_UTILS_EXTENSION_NAME);
    if (desc->enable_validation) {
        validation = rv_has_layer(validation_layer);
        if (!validation)
            rv_log(ctx, "VK_LAYER_KHRONOS_validation unavailable");
        debug_utils = ctx->debug_enabled != 0;
        if (debug_utils) {
            debug_info.sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT;
            debug_info.messageSeverity = VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT |
                                         VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT;
            debug_info.messageType = VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT |
                                     VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT |
                                     VK_DEBUG_UTILS_MESSAGE_TYPE_PERFORMANCE_BIT_EXT;
            debug_info.pfnUserCallback = rv_debug_message;
            debug_info.pUserData = ctx;
            info.pNext = &debug_info;
        }
        if (validation && rv_has_instance_extension(validation_layer, VK_EXT_VALIDATION_FEATURES_EXTENSION_NAME)) {
            rv_append_extension(extensions, &extension_count, VK_EXT_VALIDATION_FEATURES_EXTENSION_NAME);
            validation_info.sType = VK_STRUCTURE_TYPE_VALIDATION_FEATURES_EXT;
            validation_info.pNext = info.pNext;
            validation_info.enabledValidationFeatureCount = 1;
            validation_info.pEnabledValidationFeatures = &sync_validation;
            info.pNext = &validation_info;
        }
    }
    application.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    application.pApplicationName = "Hue RHI";
    application.pEngineName = "Hue RHI";
    application.apiVersion = VK_API_VERSION_1_3;
    info.pApplicationInfo = &application;
    info.enabledExtensionCount = extension_count;
    info.ppEnabledExtensionNames = extensions;
    if (validation) {
        info.enabledLayerCount = 1;
        info.ppEnabledLayerNames = &validation_layer;
    }
    result = vkCreateInstance(&info, NULL, &ctx->instance);
    free(extensions);
    if (result != VK_SUCCESS) {
        ctx->instance = VK_NULL_HANDLE;
        return rv_vk_result(ctx, result, "vkCreateInstance");
    }
    if (debug_utils) {
        create_debug = (PFN_vkCreateDebugUtilsMessengerEXT)
            vkGetInstanceProcAddr(ctx->instance, "vkCreateDebugUtilsMessengerEXT");
        ctx->destroy_debug=(PFN_vkDestroyDebugUtilsMessengerEXT)
            vkGetInstanceProcAddr(ctx->instance,"vkDestroyDebugUtilsMessengerEXT");
        // Never create a callback which cannot be detached on shutdown.
        if (create_debug&&ctx->destroy_debug) {
            result = create_debug(ctx->instance, &debug_info, NULL, &ctx->debug_messenger);
            if (result != VK_SUCCESS) {
                ctx->debug_messenger = VK_NULL_HANDLE;
                return rv_vk_result(ctx, result, "vkCreateDebugUtilsMessengerEXT");
            }
        }
    }
    return RHI_OK;
}

static rhi_result_t rv_create_surface(rv_t *ctx)
{
    if (ctx->surface_desc.create) {
        VkResult result = (VkResult)ctx->surface_desc.create(
            ctx->surface_desc.user, (void *)ctx->instance, &ctx->surface);
        if (result != VK_SUCCESS) {
            ctx->surface = VK_NULL_HANDLE;
            return rv_vk_result(ctx, result, "surface callback");
        }
        return ctx->surface ? RHI_OK : RHI_ERROR_INVALID_ARGUMENT;
    }
#ifdef _WIN32
    {
        VkWin32SurfaceCreateInfoKHR info = {0};
        VkResult result;
        info.sType = VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR;
        info.hwnd = (HWND)ctx->surface_desc.win32_hwnd;
        info.hinstance = (HINSTANCE)ctx->surface_desc.win32_hinstance;
        if (!info.hwnd)
            return RHI_ERROR_INVALID_ARGUMENT;
        if (!info.hinstance)
            info.hinstance = (HINSTANCE)GetWindowLongPtrW(info.hwnd, GWLP_HINSTANCE);
        if (!info.hinstance)
            return RHI_ERROR_INVALID_ARGUMENT;
        result = vkCreateWin32SurfaceKHR(ctx->instance, &info, NULL, &ctx->surface);
        if (result != VK_SUCCESS)
            ctx->surface = VK_NULL_HANDLE;
        return rv_vk_result(ctx, result, "vkCreateWin32SurfaceKHR");
    }
#else
    return RHI_ERROR_INVALID_ARGUMENT;
#endif
}

static int rv_queue_family(VkPhysicalDevice device, VkSurfaceKHR surface, uint32_t *family,
                           VkQueueFamilyProperties *queue_info)
{
    VkQueueFamilyProperties *properties;
    uint32_t count = 0;
    uint32_t i;
    int found = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, NULL);
    if (!count)
        return 0;
    properties = calloc(count, sizeof(*properties));
    if (!properties)
        return 0;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, properties);
    for (i = 0; i < count; ++i) {
        VkBool32 present = VK_FALSE;
        if (properties[i].queueCount && (properties[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) &&
            (!surface || (vkGetPhysicalDeviceSurfaceSupportKHR(device, i, surface, &present) == VK_SUCCESS &&
            present))) {
            *family = i;
            *queue_info = properties[i];
            found = 1;
            break;
        }
    }
    free(properties);
    return found;
}

static int rv_find_device_extensions(VkPhysicalDevice device, uint32_t headless, uint32_t surface_maintenance,
                                     int *portability, const char **maintenance, int *mesh, int *budget)
{
    VkExtensionProperties *properties;
    uint32_t count = 0;
    int found = 0;
    *portability = *mesh = *budget = 0;
    *maintenance = NULL;
    if (vkEnumerateDeviceExtensionProperties(device, NULL, &count, NULL) != VK_SUCCESS)
        return 0;
    if (!count) return headless != 0;
    properties = calloc(count, sizeof(*properties));
    if (!properties)
        return 0;
    if (vkEnumerateDeviceExtensionProperties(device, NULL, &count, properties) == VK_SUCCESS) {
        found = headless || rv_has_extension(properties, count, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
        *portability = rv_has_extension(properties, count, "VK_KHR_portability_subset");
        *mesh = rv_has_extension(properties, count, VK_EXT_MESH_SHADER_EXTENSION_NAME);
        *budget = rv_has_extension(properties, count, VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);
        *maintenance = NULL;
        if ((surface_maintenance & RV_SURFACE_MAINTENANCE_KHR) &&
            rv_has_extension(properties, count, "VK_KHR_swapchain_maintenance1"))
            *maintenance = "VK_KHR_swapchain_maintenance1";
        else if ((surface_maintenance & RV_SURFACE_MAINTENANCE_EXT) &&
                 rv_has_extension(properties, count, "VK_EXT_swapchain_maintenance1"))
            *maintenance = "VK_EXT_swapchain_maintenance1";
    }
    free(properties);
    return found;
}

static int rv_find_surface_format(VkPhysicalDevice device, VkSurfaceKHR surface,
                                  VkSurfaceFormatKHR *selected)
{
    static const VkFormat preferred[] = {
        VK_FORMAT_B8G8R8A8_SRGB, VK_FORMAT_R8G8B8A8_SRGB,
        VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM
    };
    VkSurfaceFormatKHR formats[RV_MAX_SURFACE_FORMATS];
    uint32_t count = RV_MAX_SURFACE_FORMATS;
    uint32_t i;
    size_t j;
    VkResult result = vkGetPhysicalDeviceSurfaceFormatsKHR(device, surface, &count, formats);
    if (result != VK_SUCCESS && result != VK_INCOMPLETE)
        return 0;
    for (j = 0; j < sizeof(preferred) / sizeof(preferred[0]); ++j) {
        for (i = 0; i < count; ++i) {
            if (formats[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR &&
                (formats[i].format == preferred[j] || formats[i].format == VK_FORMAT_UNDEFINED)) {
                selected->format = preferred[j];
                selected->colorSpace = formats[i].colorSpace;
                return 1;
            }
        }
    }
    return 0;
}

static int rv_find_offscreen_format(VkPhysicalDevice device, VkSurfaceFormatKHR *selected)
{
    VkImageFormatProperties limits;
    VkFormat format = VK_FORMAT_R8G8B8A8_SRGB;
    if (vkGetPhysicalDeviceImageFormatProperties(device, format, VK_IMAGE_TYPE_2D,
        VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT |
        VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_SAMPLED_BIT, 0, &limits) != VK_SUCCESS)
        return 0;
    selected->format = format;
    selected->colorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR;
    return 1;
}

static rhi_result_t rv_check_surface_format(rv_t *ctx)
{
    VkSurfaceFormatKHR formats[RV_MAX_SURFACE_FORMATS];
    uint32_t count = RV_MAX_SURFACE_FORMATS;
    uint32_t i;
    VkResult result = vkGetPhysicalDeviceSurfaceFormatsKHR(
        ctx->physical, ctx->surface, &count, formats);
    if (result == VK_ERROR_OUT_OF_DATE_KHR) return RHI_SKIP;
    if (result != VK_SUCCESS && result != VK_INCOMPLETE)
        return rv_vk_result(ctx, result, "vkGetPhysicalDeviceSurfaceFormatsKHR");
    for (i = 0; i < count; ++i) {
        if (formats[i].colorSpace == ctx->color_space &&
            (formats[i].format == ctx->surface_format || formats[i].format == VK_FORMAT_UNDEFINED))
            return RHI_OK;
    }
    /* Graphics pipelines bake the selected color format. */
    rv_log(ctx, "Vulkan surface no longer exposes the selected color format");
    return result == VK_INCOMPLETE ? RHI_ERROR_LIMIT : RHI_ERROR_UNSUPPORTED;
}

static VkFormat rv_find_depth_format(VkPhysicalDevice physical)
{
    static const VkFormat formats[] = {
        VK_FORMAT_D32_SFLOAT, VK_FORMAT_X8_D24_UNORM_PACK32, VK_FORMAT_D16_UNORM
    };
    size_t i;
    for (i = 0; i < sizeof formats / sizeof formats[0]; ++i) {
        VkFormatProperties properties;
        vkGetPhysicalDeviceFormatProperties(physical, formats[i], &properties);
        if (properties.optimalTilingFeatures & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT)
            return formats[i];
    }
    return VK_FORMAT_UNDEFINED;
}

static int rv_supports_bindless(const VkPhysicalDeviceFeatures *core_features,
                                const VkPhysicalDeviceVulkan12Features *features,
                                const VkPhysicalDeviceDescriptorIndexingProperties *limits)
{
    const uint32_t total = RV_BUFFER_CAPACITY + RV_TEXTURE_CAPACITY + RV_SAMPLER_CAPACITY;
    /* HueSL indexes the heap with draw-uniform, runtime push-constant values. */
    return core_features->shaderStorageBufferArrayDynamicIndexing &&
           core_features->shaderSampledImageArrayDynamicIndexing &&
           features->runtimeDescriptorArray &&
           features->shaderStorageBufferArrayNonUniformIndexing &&
           features->shaderSampledImageArrayNonUniformIndexing &&
           features->descriptorBindingPartiallyBound &&
           features->descriptorBindingUpdateUnusedWhilePending &&
           features->descriptorBindingStorageBufferUpdateAfterBind &&
           features->descriptorBindingSampledImageUpdateAfterBind &&
           limits->maxDescriptorSetUpdateAfterBindStorageBuffers >= RV_BUFFER_CAPACITY &&
           limits->maxDescriptorSetUpdateAfterBindSampledImages >= RV_TEXTURE_CAPACITY &&
           limits->maxDescriptorSetUpdateAfterBindSamplers >= RV_SAMPLER_CAPACITY &&
           limits->maxPerStageDescriptorUpdateAfterBindStorageBuffers >= RV_BUFFER_CAPACITY &&
           limits->maxPerStageDescriptorUpdateAfterBindSampledImages >= RV_TEXTURE_CAPACITY &&
           limits->maxPerStageDescriptorUpdateAfterBindSamplers >= RV_SAMPLER_CAPACITY &&
           limits->maxPerStageUpdateAfterBindResources >= total &&
           limits->maxUpdateAfterBindDescriptorsInAllPools >= total;
}

static rhi_result_t rv_create_device(rv_t *ctx, uint32_t force_fallback)
{
    VkPhysicalDevice *devices;
    uint32_t count = 0;
    uint32_t i;
    int selected_score = 0;
    int portability = 0;
    const char *extensions[5] = {VK_KHR_SWAPCHAIN_EXTENSION_NAME};
    VkPhysicalDeviceMeshShaderFeaturesEXT mesh = {0};
    uint32_t extension_count = ctx->headless ? 0u : 1u;
    const char *maintenance_extension = NULL;
#ifdef VK_EXT_swapchain_maintenance1
    VkPhysicalDeviceSwapchainMaintenance1FeaturesEXT maintenance = {0};
#endif
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo queue = {0};
    VkPhysicalDeviceFeatures core_features = {0};
    VkPhysicalDeviceVulkan13Features v13 = {0};
    VkPhysicalDeviceVulkan12Features v12 = {0};
    VkDeviceCreateInfo info = {0};
    VkResult result;
    result = vkEnumeratePhysicalDevices(ctx->instance, &count, NULL);
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkEnumeratePhysicalDevices");
    if (!count)
        return RHI_ERROR_UNSUPPORTED;
    devices = calloc(count, sizeof(*devices));
    if (!devices)
        return RHI_ERROR_OUT_OF_MEMORY;
    result = vkEnumeratePhysicalDevices(ctx->instance, &count, devices);
    if (result != VK_SUCCESS) {
        free(devices);
        return rv_vk_result(ctx, result, "vkEnumeratePhysicalDevices");
    }
    for (i = 0; i < count; ++i) {
        VkPhysicalDeviceProperties2 properties = {0};
        VkPhysicalDeviceDescriptorIndexingProperties limits = {0};
        VkPhysicalDeviceFeatures2 features = {0};
        VkSurfaceFormatKHR format;
        VkFormat depth_format;
        uint32_t family;
        VkQueueFamilyProperties queue_info;
        int device_mesh, device_budget;
        int device_portability;
        const char *device_maintenance;
        int bindless, score;
        properties.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
        limits.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_PROPERTIES;
        properties.pNext = &limits;
        vkGetPhysicalDeviceProperties2(devices[i], &properties);
        if (properties.properties.apiVersion < VK_API_VERSION_1_3 ||
            !rv_find_device_extensions(devices[i], ctx->headless, ctx->surface_maintenance,
                                       &device_portability, &device_maintenance, &device_mesh, &device_budget) ||
            !rv_queue_family(devices[i], ctx->surface, &family, &queue_info) ||
            !(ctx->headless ? rv_find_offscreen_format(devices[i], &format) :
                               rv_find_surface_format(devices[i], ctx->surface, &format)))
            continue;
        depth_format = rv_find_depth_format(devices[i]);
        if (depth_format == VK_FORMAT_UNDEFINED)
            continue;
        v12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES;
        v13.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES;
        v12.pNext = &v13;
#ifdef VK_EXT_swapchain_maintenance1
        maintenance.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_EXT;
        maintenance.swapchainMaintenance1 = VK_FALSE;
        v13.pNext = device_maintenance ? &maintenance : NULL;
#endif
        mesh = (VkPhysicalDeviceMeshShaderFeaturesEXT){.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT};
        if (device_mesh) {
            mesh.pNext = v13.pNext;
            v13.pNext = &mesh;
        }
        features.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;
        features.pNext = &v12;
        vkGetPhysicalDeviceFeatures2(devices[i], &features);
        if (!v13.dynamicRendering || !v13.synchronization2)
            continue;
        bindless = !force_fallback && rv_supports_bindless(&features.features, &v12, &limits);
        score = 1 + (bindless ? 4 : 0);
        if (properties.properties.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU)
            score += 2;
        if (properties.properties.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU)
            score += 1;
        if (score > selected_score) {
            selected_score = score;
            ctx->physical = devices[i];
            ctx->graphics_family = family;
            ctx->queue_info = queue_info;
            ctx->mesh_enabled = mesh.meshShader;
            ctx->budget_enabled = (uint32_t)device_budget;
            ctx->bc_compression = features.features.textureCompressionBC;
            ctx->surface_format = format.format;
            ctx->depth_format = depth_format;
            ctx->color_space = format.colorSpace;
            ctx->bindless = (uint32_t)bindless;
            ctx->limits = properties.properties.limits;
            portability = device_portability;
#ifdef VK_EXT_swapchain_maintenance1
            maintenance_extension = maintenance.swapchainMaintenance1 ? device_maintenance : NULL;
#endif
        }
    }
    free(devices);
    if (!ctx->physical) {
        rv_log(ctx, ctx->headless ?
            "No Vulkan 1.3 device with dynamic rendering, depth, synchronization2 and a graphics queue with RGBA8 sRGB targets" :
            "No Vulkan 1.3 device with dynamic rendering, depth, synchronization2 and a graphics/present queue");
        return RHI_ERROR_UNSUPPORTED;
    }
    vkGetPhysicalDeviceMemoryProperties(ctx->physical, &ctx->memory_properties);
    memset(&v12, 0, sizeof(v12));
    memset(&v13, 0, sizeof(v13));
    v13.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES;
    v13.synchronization2 = VK_TRUE;
    v13.dynamicRendering = VK_TRUE;
    v12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES;
    v12.pNext = &v13;
#ifdef VK_EXT_swapchain_maintenance1
    if (maintenance_extension) {
        maintenance.swapchainMaintenance1 = VK_TRUE;
        v13.pNext = &maintenance;
        ctx->present_fences = 1;
    }
#endif
    if (ctx->mesh_enabled) {
        VkPhysicalDeviceMeshShaderPropertiesEXT props = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT };
        VkPhysicalDeviceProperties2 gpu = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &props };
        vkGetPhysicalDeviceProperties2(ctx->physical, &gpu);
        ctx->max_mesh_groups = props.maxMeshWorkGroupCount[0] < props.maxMeshWorkGroupTotalCount
            ? props.maxMeshWorkGroupCount[0] : props.maxMeshWorkGroupTotalCount;
        mesh = (VkPhysicalDeviceMeshShaderFeaturesEXT){
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT,
            .pNext = v13.pNext, .meshShader = VK_TRUE };
        v13.pNext = &mesh;
        extensions[extension_count++] = VK_EXT_MESH_SHADER_EXTENSION_NAME;
    }
    if (ctx->budget_enabled) extensions[extension_count++] = VK_EXT_MEMORY_BUDGET_EXTENSION_NAME;
    core_features.textureCompressionBC = ctx->bc_compression;
    if (ctx->bindless) {
        core_features.shaderStorageBufferArrayDynamicIndexing = VK_TRUE;
        core_features.shaderSampledImageArrayDynamicIndexing = VK_TRUE;
        v12.runtimeDescriptorArray = VK_TRUE;
        v12.shaderStorageBufferArrayNonUniformIndexing = VK_TRUE;
        v12.shaderSampledImageArrayNonUniformIndexing = VK_TRUE;
        v12.descriptorBindingPartiallyBound = VK_TRUE;
        v12.descriptorBindingUpdateUnusedWhilePending = VK_TRUE;
        v12.descriptorBindingStorageBufferUpdateAfterBind = VK_TRUE;
        v12.descriptorBindingSampledImageUpdateAfterBind = VK_TRUE;
    }
    queue.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
    queue.queueFamilyIndex = ctx->graphics_family;
    queue.queueCount = 1;
    queue.pQueuePriorities = &priority;
    info.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
    info.pNext = &v12;
    info.pEnabledFeatures = &core_features;
    info.queueCreateInfoCount = 1;
    info.pQueueCreateInfos = &queue;
    if (portability)
        extensions[extension_count++] = "VK_KHR_portability_subset";
    if (maintenance_extension)
        extensions[extension_count++] = maintenance_extension;
    info.enabledExtensionCount = extension_count;
    info.ppEnabledExtensionNames = extensions;
    result = vkCreateDevice(ctx->physical, &info, NULL, &ctx->device);
    if (result != VK_SUCCESS) {
        ctx->device = VK_NULL_HANDLE;
        return rv_vk_result(ctx, result, "vkCreateDevice");
    }
    vkGetDeviceQueue(ctx->device, ctx->graphics_family, 0, &ctx->graphics_queue);
    if (ctx->mesh_enabled) {
        ctx->draw_mesh = (PFN_vkCmdDrawMeshTasksEXT)vkGetDeviceProcAddr(ctx->device, "vkCmdDrawMeshTasksEXT");
        if (!ctx->draw_mesh) ctx->mesh_enabled = 0;
    }
    if (ctx->debug_enabled) {
        ctx->set_name = (PFN_vkSetDebugUtilsObjectNameEXT)vkGetDeviceProcAddr(ctx->device, "vkSetDebugUtilsObjectNameEXT");
        ctx->marker = (PFN_vkCmdInsertDebugUtilsLabelEXT)vkGetDeviceProcAddr(ctx->device, "vkCmdInsertDebugUtilsLabelEXT");
    }
    return RHI_OK;
}

static int rv_read_extent(rv_t *ctx, VkExtent2D *extent)
{
    if (ctx->surface_desc.extent) {
        ctx->surface_desc.extent(ctx->surface_desc.user, &extent->width, &extent->height);
        return 1;
    }
#ifdef _WIN32
    if (!ctx->surface_desc.create) {
        HWND window = (HWND)ctx->surface_desc.win32_hwnd;
        RECT rect;
        if (!IsIconic(window) && GetClientRect(window, &rect)) {
            extent->width = (uint32_t)(rect.right - rect.left);
            extent->height = (uint32_t)(rect.bottom - rect.top);
        }
        return 1;
    }
#endif
    return 0;
}

static uint32_t rv_clamp_extent(uint32_t value, uint32_t minimum, uint32_t maximum)
{
    if (value < minimum)
        return minimum;
    if (value > maximum)
        return maximum;
    return value;
}

static VkCompositeAlphaFlagBitsKHR rv_composite_alpha(VkCompositeAlphaFlagsKHR available)
{
    static const VkCompositeAlphaFlagBitsKHR preferred[] = {
        VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
        VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR,
        VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR,
        VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR
    };
    size_t i;
    for (i = 0; i < sizeof(preferred) / sizeof(preferred[0]); ++i) {
        if (available & preferred[i])
            return preferred[i];
    }
    return 0;
}

static VkResult rv_wait_for_swapchain(rv_t *ctx)
{
    uint32_t i;
    VkResult result = vkDeviceWaitIdle(ctx->device);
    if (result != VK_SUCCESS)
        return result;
    for (i = 0; i < ctx->swapchain.image_count; ++i) {
        rv_swap_image_t *image = &ctx->swapchain.images[i];
        if (image->present_pending) {
            result = vkWaitForFences(ctx->device, 1, &image->present_fence, VK_TRUE, UINT64_MAX);
            if (result != VK_SUCCESS)
                return result;
        }
    }
    /* Core WSI has no host fence for the final presentation. */
    return VK_SUCCESS;
}

static void rv_destroy_swapchain(rv_t *ctx, rv_swapchain_t *swapchain)
{
    uint32_t i;
    for (i = 0; i < swapchain->image_count; ++i) {
        rv_swap_image_t *image = &swapchain->images[i];
        if (image->present_fence)
            vkDestroyFence(ctx->device, image->present_fence, NULL);
        if (image->rendered)
            vkDestroySemaphore(ctx->device, image->rendered, NULL);
        if (image->view)
            vkDestroyImageView(ctx->device, image->view, NULL);
        if (image->depth_view)
            vkDestroyImageView(ctx->device, image->depth_view, NULL);
        if (image->depth_image)
            vkDestroyImage(ctx->device, image->depth_image, NULL);
        if (image->depth_memory)
            vkFreeMemory(ctx->device, image->depth_memory, NULL);
    }
    if (swapchain->handle)
        vkDestroySwapchainKHR(ctx->device, swapchain->handle, NULL);
    memset(swapchain, 0, sizeof(*swapchain));
}

static rhi_result_t rv_create_depth_image(rv_t *ctx, VkExtent2D extent, rv_swap_image_t *slot, uint32_t sampled)
{
    VkImageCreateInfo image = {0};
    VkImageViewCreateInfo view = {0};
    VkMemoryRequirements requirements;
    VkImage native_image;
    VkImageView native_view;
    VkResult result;
    rhi_result_t status;

    image.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    image.imageType = VK_IMAGE_TYPE_2D;
    image.format = ctx->depth_format;
    image.extent = (VkExtent3D){extent.width, extent.height, 1};
    image.mipLevels = 1;
    image.arrayLayers = 1;
    image.samples = VK_SAMPLE_COUNT_1_BIT;
    image.tiling = VK_IMAGE_TILING_OPTIMAL;
    image.usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT |
                  (sampled ? VK_IMAGE_USAGE_SAMPLED_BIT : 0);
    image.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    image.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    result = vkCreateImage(ctx->device, &image, NULL, &native_image);
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkCreateImage (depth)");
    slot->depth_image = native_image;

    vkGetImageMemoryRequirements(ctx->device, slot->depth_image, &requirements);
    status = rv_allocate_memory(ctx, &requirements, VK_NULL_HANDLE, slot->depth_image, 0,
                                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &slot->depth_memory, NULL);
    if (status != RHI_OK)
        return status;
    result = vkBindImageMemory(ctx->device, slot->depth_image, slot->depth_memory, 0);
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkBindImageMemory (depth)");

    view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    view.image = slot->depth_image;
    view.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view.format = ctx->depth_format;
    view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
    view.subresourceRange.levelCount = 1;
    view.subresourceRange.layerCount = 1;
    result = vkCreateImageView(ctx->device, &view, NULL, &native_view);
    if (result == VK_SUCCESS)
        slot->depth_view = native_view;
    return rv_vk_result(ctx, result, "vkCreateImageView (depth)");
}

static rhi_result_t rv_create_swap_depth(rv_t *ctx, VkExtent2D extent, rv_swap_image_t *slot)
{
    return rv_create_depth_image(ctx, extent, slot, 0);
}

static rhi_result_t rv_resize_swapchain(rv_t *ctx, VkExtent2D requested, int have_extent)
{
    VkSurfaceCapabilitiesKHR caps;
    VkSwapchainCreateInfoKHR info = {0};
    VkSemaphoreCreateInfo semaphore = {0};
    rv_swapchain_t replacement = {0};
    VkImage images[RV_MAX_SWAP_IMAGES];
    uint32_t count = RV_MAX_SWAP_IMAGES;
    uint32_t i;
    VkResult result;
    rhi_result_t status;

    result = vkGetPhysicalDeviceSurfaceCapabilitiesKHR(ctx->physical, ctx->surface, &caps);
    if (result == VK_ERROR_OUT_OF_DATE_KHR)
        return RHI_SKIP;
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkGetPhysicalDeviceSurfaceCapabilitiesKHR");
    if (caps.currentExtent.width != UINT32_MAX) {
        replacement.extent = caps.currentExtent;
    } else {
        if (!have_extent) {
            rv_log(ctx, "Vulkan surface requires a drawable extent callback");
            return RHI_ERROR_INVALID_ARGUMENT;
        }
        replacement.extent.width = rv_clamp_extent(requested.width, caps.minImageExtent.width,
                                                   caps.maxImageExtent.width);
        replacement.extent.height = rv_clamp_extent(requested.height, caps.minImageExtent.height,
                                                    caps.maxImageExtent.height);
    }
    if (!replacement.extent.width || !replacement.extent.height)
        return RHI_SKIP;
    status = rv_check_surface_format(ctx);
    if (status != RHI_OK)
        return status;
    replacement.requested_extent = requested;
    info.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR;
    info.surface = ctx->surface;
    info.minImageCount = caps.minImageCount > 3u ? caps.minImageCount : 3u;
    if (caps.maxImageCount && info.minImageCount > caps.maxImageCount)
        info.minImageCount = caps.maxImageCount;
    if (info.minImageCount > RV_MAX_SWAP_IMAGES)
        return RHI_ERROR_LIMIT;
    info.imageFormat = ctx->surface_format;
    info.imageColorSpace = ctx->color_space;
    info.imageExtent = replacement.extent;
    info.imageArrayLayers = 1;
    info.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    info.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    info.preTransform = caps.currentTransform;
    info.compositeAlpha = rv_composite_alpha(caps.supportedCompositeAlpha);
    info.presentMode = VK_PRESENT_MODE_FIFO_KHR;
    info.clipped = VK_TRUE;
    info.oldSwapchain = ctx->swapchain.handle;
    if (!(caps.supportedUsageFlags & info.imageUsage) || !info.compositeAlpha)
        return RHI_ERROR_UNSUPPORTED;

    if (info.oldSwapchain) {
        result = rv_wait_for_swapchain(ctx);
        if (result != VK_SUCCESS) {
            ctx->failed=1;
            return rv_vk_result(ctx, result, "wait for swapchain resize");
        }
    }
    result = vkCreateSwapchainKHR(ctx->device, &info, NULL, &replacement.handle);
    /* A create call with oldSwapchain retires it even when create fails. */
    rv_destroy_swapchain(ctx, &ctx->swapchain);
    if (result == VK_ERROR_OUT_OF_DATE_KHR)
        return RHI_SKIP;
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkCreateSwapchainKHR");
    result = vkGetSwapchainImagesKHR(ctx->device, replacement.handle, &count, images);
    if (result != VK_SUCCESS) {
        status = result == VK_INCOMPLETE ? RHI_ERROR_LIMIT :
            rv_vk_result(ctx, result, "vkGetSwapchainImagesKHR");
        rv_destroy_swapchain(ctx, &replacement);
        return status;
    }
    replacement.image_count = count;
    semaphore.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
    for (i = 0; i < count; ++i) {
        VkImageViewCreateInfo view = {0};
        rv_swap_image_t *image = &replacement.images[i];
        image->image = images[i];
        view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
        view.image = image->image;
        view.viewType = VK_IMAGE_VIEW_TYPE_2D;
        view.format = ctx->surface_format;
        view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        view.subresourceRange.levelCount = 1;
        view.subresourceRange.layerCount = 1;
        result = vkCreateImageView(ctx->device, &view, NULL, &image->view);
        if (result != VK_SUCCESS) {
            image->view = VK_NULL_HANDLE;
            rv_destroy_swapchain(ctx, &replacement);
            return rv_vk_result(ctx, result, "vkCreateImageView (swapchain)");
        }
        status = rv_create_swap_depth(ctx, replacement.extent, image);
        if (status != RHI_OK) {
            rv_destroy_swapchain(ctx, &replacement);
            return status;
        }
        result = vkCreateSemaphore(ctx->device, &semaphore, NULL, &image->rendered);
        if (result != VK_SUCCESS) {
            image->rendered = VK_NULL_HANDLE;
            rv_destroy_swapchain(ctx, &replacement);
            return rv_vk_result(ctx, result, "vkCreateSemaphore (present)");
        }
        if (ctx->present_fences) {
            VkFenceCreateInfo fence = {0};
            fence.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
            result = vkCreateFence(ctx->device, &fence, NULL, &image->present_fence);
            if (result != VK_SUCCESS) {
                image->present_fence = VK_NULL_HANDLE;
                rv_destroy_swapchain(ctx, &replacement);
                return rv_vk_result(ctx, result, "vkCreateFence (present)");
            }
        }
    }
    ctx->swapchain = replacement;
    ctx->swapchain_stale = 0;
    return RHI_OK;
}

static rhi_result_t rv_init_frames(rv_t *ctx)
{
    VkCommandPoolCreateInfo pool = {0};
    VkCommandBufferAllocateInfo buffer = {0};
    VkSemaphoreCreateInfo semaphore = {0};
    VkFenceCreateInfo fence = {0};
    uint32_t i;
    pool.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
    pool.flags = VK_COMMAND_POOL_CREATE_TRANSIENT_BIT;
    pool.queueFamilyIndex = ctx->graphics_family;
    buffer.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    buffer.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    buffer.commandBufferCount = 1;
    semaphore.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
    fence.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
    fence.flags = VK_FENCE_CREATE_SIGNALED_BIT;
    for (i = 0; i < RV_FRAME_COUNT; ++i) {
        rv_frame_t *frame = &ctx->frames[i];
        VkResult result = vkCreateCommandPool(ctx->device, &pool, NULL, &frame->pool);
        if (result != VK_SUCCESS) {
            frame->pool = VK_NULL_HANDLE;
            return rv_vk_result(ctx, result, "vkCreateCommandPool (frame)");
        }
        buffer.commandPool = frame->pool;
        result = vkAllocateCommandBuffers(ctx->device, &buffer, &frame->cmd);
        if (result != VK_SUCCESS) {
            frame->cmd = VK_NULL_HANDLE;
            return rv_vk_result(ctx, result, "vkAllocateCommandBuffers (frame)");
        }
        if (!ctx->headless) {
            result = vkCreateSemaphore(ctx->device, &semaphore, NULL, &frame->acquired);
            if (result != VK_SUCCESS) {
                frame->acquired = VK_NULL_HANDLE;
                return rv_vk_result(ctx, result, "vkCreateSemaphore (acquire)");
            }
        }
        result = vkCreateFence(ctx->device, &fence, NULL, &frame->fence);
        if (result != VK_SUCCESS) {
            frame->fence = VK_NULL_HANDLE;
            return rv_vk_result(ctx, result, "vkCreateFence (frame)");
        }
    }
    return RHI_OK;
}

#include "rhi_vulkan_info.h"
#include "rhi_vulkan_compute.h"

static void rv_detach_debug(rv_t *ctx)
{
    if (ctx->debug_messenger) {
        // Created only when both extension functions were resolved.
        ctx->destroy_debug(ctx->instance,ctx->debug_messenger,NULL);
        ctx->debug_messenger=VK_NULL_HANDLE;
    }
    ctx->destroy_debug=NULL;
}
static int rv_completion_safe(VkResult result)
{
    return result==VK_SUCCESS||result==VK_ERROR_DEVICE_LOST;
}
static void rv_quarantine(rv_t *ctx,VkResult result,const char *operation)
{
    rv_t *head;
    (void)rv_vk_result(ctx,result,operation);
    rv_log(ctx,"Vulkan queue completion unproved; retaining failed device until process teardown");
    // No further native calls after shutdown returns. The retained context
    // must not retain caller callback authority beyond the device lifetime.
    rv_detach_debug(ctx);
    ctx->log=NULL;ctx->log_user=NULL;
    memset(&ctx->surface_desc,0,sizeof ctx->surface_desc);
    ctx->failed=1;
    head=atomic_load_explicit(&rv_quarantine_list,memory_order_relaxed);
    do{ctx->quarantine_next=head;}
    while(!atomic_compare_exchange_weak_explicit(&rv_quarantine_list,&head,ctx,
        memory_order_release,memory_order_relaxed));
}
static void rv_shutdown(void *backend)
{
    rv_t *ctx = backend;
    uint32_t i;
    if (!ctx)
        return;
    if (ctx->device) {
        VkResult completed=VK_SUCCESS;
        if (ctx->image_acquired) {
            VkSemaphoreSubmitInfo wait = {0};
            VkSubmitInfo2 submit = {0};
            wait.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
            wait.semaphore = ctx->frames[ctx->frame_index].acquired;
            wait.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
            submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
            submit.waitSemaphoreInfoCount = 1;
            submit.pWaitSemaphoreInfos = &wait;
            completed=vkQueueSubmit2(ctx->graphics_queue, 1, &submit, VK_NULL_HANDLE);
            if (!rv_completion_safe(completed)) {
                rv_quarantine(ctx,completed,"vkQueueSubmit2 (shutdown acquire)");
                return;
            }
        }
        if (completed!=VK_ERROR_DEVICE_LOST)
            completed=rv_wait_for_swapchain(ctx);
        if (!rv_completion_safe(completed)) {
            rv_quarantine(ctx,completed,"vkDeviceWaitIdle/present fences (shutdown)");
            return;
        }
        for (i = 0; i < RV_KERNEL_CAPACITY; ++i) rv_drop_kernel(ctx, &ctx->kernels[i]);
        if (ctx->pipeline_cache) vkDestroyPipelineCache(ctx->device, ctx->pipeline_cache, NULL);
        for (i = 0; i < RV_TARGET_CAPACITY; ++i) {
            rv_target_t *target = &ctx->targets[i];
            /* Sampled depth lives in the texture pool; only private depth is freed here. */
            if (!target->depth_texture) {
                if (target->depth_view) vkDestroyImageView(ctx->device, target->depth_view, NULL);
                if (target->depth_image) vkDestroyImage(ctx->device, target->depth_image, NULL);
                if (target->depth_memory) vkFreeMemory(ctx->device, target->depth_memory, NULL);
            }
            target->depth_view = VK_NULL_HANDLE;
            target->depth_image = VK_NULL_HANDLE;
            target->depth_memory = VK_NULL_HANDLE;
        }
        rv_destroy_resources(ctx);
        rv_destroy_swapchain(ctx, &ctx->swapchain);
        for (i = 0; i < RV_FRAME_COUNT; ++i) {
            rv_frame_t *frame = &ctx->frames[i];
            if (frame->timestamps) vkDestroyQueryPool(ctx->device, frame->timestamps, NULL);
            if (frame->pool)
                vkDestroyCommandPool(ctx->device, frame->pool, NULL);
            if (frame->acquired)
                vkDestroySemaphore(ctx->device, frame->acquired, NULL);
            if (frame->fence)
                vkDestroyFence(ctx->device, frame->fence, NULL);
        }
        vkDestroyDevice(ctx->device, NULL);
    }
    if (ctx->surface)
        vkDestroySurfaceKHR(ctx->instance, ctx->surface, NULL);
    rv_detach_debug(ctx);
    if (ctx->instance)
        vkDestroyInstance(ctx->instance, NULL);
    free(ctx);
}

static rhi_result_t rv_init(const rhi_device_desc_t *desc, void **out_backend)
{
    rv_t *ctx;
    rhi_result_t result;
    const rhi_surface_desc_t *surface = &desc->surface;
    int headless = !surface->create && !surface->extent && !surface->user &&
        !surface->extensions && !surface->extension_count &&
        !surface->win32_hwnd && !surface->win32_hinstance;
    if (!headless && !surface->create) {
#ifdef _WIN32
        if (!surface->win32_hwnd)
            return RHI_ERROR_INVALID_ARGUMENT;
#else
        return RHI_ERROR_INVALID_ARGUMENT;
#endif
    }
    ctx = calloc(1, sizeof(*ctx));
    if (!ctx)
        return RHI_ERROR_OUT_OF_MEMORY;
    ctx->log = desc->log;
    ctx->log_user = desc->log_user;
    ctx->surface_desc = desc->surface;
    ctx->headless = (uint32_t)headless;
    result = rv_create_instance(ctx, desc);
    if (result == RHI_OK && !ctx->headless)
        result = rv_create_surface(ctx);
    if (result == RHI_OK)
        result = rv_create_device(ctx, desc->force_bindful_fallback);
    if (result == RHI_OK) {
        ctx->target_caps=rv_query_target_caps(ctx);
        result = rv_init_frames(ctx);
    }
    if (result == RHI_OK)
        result = rv_init_resources(ctx);
    if (result == RHI_OK)
        result = rv_start_profiling(ctx);
    if (result != RHI_OK) {
        rv_shutdown(ctx);
        return result;
    }
    *out_backend = ctx;
    return RHI_OK;
}

static rhi_result_t rv_begin_frame(void *backend)
{
    rv_t *ctx = backend;
    rv_frame_t *frame = &ctx->frames[ctx->frame_index];
    VkCommandBufferBeginInfo begin = {0};
    VkExtent2D requested = {0, 0};
    VkResult result;
    rhi_result_t status;
    int have_extent;
    if (ctx->failed||ctx->resources.transfer_pending)
        return RHI_ERROR_BACKEND;
    if (ctx->frame_recording) return RHI_ERROR_INVALID_STATE;
    if (!ctx->headless) {
        have_extent = rv_read_extent(ctx, &requested);
        if (have_extent && (!requested.width || !requested.height))
            return RHI_SKIP;
        if (!ctx->swapchain.handle || ctx->swapchain_stale ||
            requested.width != ctx->swapchain.requested_extent.width ||
            requested.height != ctx->swapchain.requested_extent.height) {
            status = rv_resize_swapchain(ctx, requested, have_extent);
            if (status != RHI_OK)
                return status;
        }
    }

    result = vkWaitForFences(ctx->device, 1, &frame->fence, VK_TRUE, UINT64_MAX);
    if (result != VK_SUCCESS) {
        ctx->failed=1;
        return rv_vk_result(ctx, result, "vkWaitForFences (frame)");
    }
    rv_reap_resource_frame(ctx,ctx->frame_index);
    ctx->resident_cursor=0;ctx->swap_pass_active=0;
    result = vkResetCommandPool(ctx->device, frame->pool, 0);
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkResetCommandPool (frame)");
    status = rv_reset_frame_resources(ctx);
    if (status != RHI_OK)
        return status;

    begin.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    result = vkBeginCommandBuffer(frame->cmd, &begin);
    if (result != VK_SUCCESS)
        return rv_vk_result(ctx, result, "vkBeginCommandBuffer (frame)");
    if (!ctx->headless) {
        /* A finite wait also handles surfaces whose acquire cannot guarantee forward progress. */
        result = vkAcquireNextImageKHR(ctx->device, ctx->swapchain.handle, UINT64_C(100000000),
                                       frame->acquired, VK_NULL_HANDLE, &ctx->image_index);
        if (result == VK_TIMEOUT || result == VK_NOT_READY)
            return RHI_SKIP;
        if (result == VK_ERROR_OUT_OF_DATE_KHR) {
            ctx->swapchain_stale = 1;
            return RHI_SKIP;
        }
        if (result != VK_SUCCESS && result != VK_SUBOPTIMAL_KHR)
            return rv_vk_result(ctx, result, "vkAcquireNextImageKHR");
        if (result == VK_SUBOPTIMAL_KHR)
            ctx->swapchain_stale = 1;
        ctx->image_acquired = 1;
    }
    ctx->frame_recording = 1;
    /* Never allow a wrapped frame token to revive an old plan. Exhaustion
     * disables only this optional capability, not ordinary rendering. */
    if(ctx->compact_epoch==UINT64_MAX)ctx->compact_epoch_exhausted=1;
    else ++ctx->compact_epoch;
    rv_start_timing(ctx, frame);
    ctx->rendered = 0;
    ctx->active_pipeline = NULL;
    ctx->push_size = 0;
    return RHI_OK;
}

static void rv_swap_image_barrier(rv_t *ctx, VkImageLayout previous, VkImageLayout next,
                                 VkAccessFlags2 source_access, VkAccessFlags2 target_access)
{
    const rv_swap_image_t *image = &ctx->swapchain.images[ctx->image_index];
    const VkPipelineStageFlags2 depth_stages = VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT |
                                              VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT;
    VkImageMemoryBarrier2 barriers[2] = {{0}};
    VkImageMemoryBarrier2 *color = &barriers[0];
    VkDependencyInfo dependency = {0};
    color->sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    color->srcStageMask = VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT;
    color->srcAccessMask = source_access;
    color->dstStageMask = next == VK_IMAGE_LAYOUT_PRESENT_SRC_KHR ?
        VK_PIPELINE_STAGE_2_NONE : VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT;
    color->dstAccessMask = target_access;
    color->oldLayout = previous;
    color->newLayout = next;
    color->srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    color->dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    color->image = image->image;
    color->subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    color->subresourceRange.levelCount = 1;
    color->subresourceRange.layerCount = 1;
    dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.imageMemoryBarrierCount = 1;
    dependency.pImageMemoryBarriers = barriers;
    if (next == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL) {
        /* Clear discards old depth, but its transition must follow earlier depth writes. */
        VkImageMemoryBarrier2 *depth = &barriers[1];
        *depth = *color;
        depth->srcStageMask = depth_stages;
        depth->srcAccessMask = VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        depth->dstStageMask = depth_stages;
        depth->dstAccessMask = VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT |
                               VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        depth->oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        depth->newLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
        depth->image = image->depth_image;
        depth->subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
        dependency.imageMemoryBarrierCount = 2;
    }
    vkCmdPipelineBarrier2(ctx->frames[ctx->frame_index].cmd, &dependency);
}

static rhi_result_t rv_begin_pass(void *backend, const rhi_pass_desc_t *desc)
{
    rv_t *ctx = backend;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    VkCommandBuffer cmd = ctx->frames[ctx->frame_index].cmd;
    const rv_swap_image_t *image = &ctx->swapchain.images[ctx->image_index];
    VkRenderingAttachmentInfo color = {0};
    VkRenderingAttachmentInfo depth = {0};
    VkRenderingInfo rendering = {0};
    VkViewport viewport = {0};
    if (ctx->headless) return RHI_ERROR_UNSUPPORTED;
    rv_profile_pass_begin(ctx, 0);
    rv_swap_image_barrier(ctx, ctx->rendered ?
                          VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL : VK_IMAGE_LAYOUT_UNDEFINED,
                          VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                          ctx->rendered ? VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT : 0,
                          VK_ACCESS_2_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT);

    color.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO;
    color.imageView = image->view;
    color.imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    color.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    color.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    memcpy(color.clearValue.color.float32, desc->clear_color, sizeof(color.clearValue.color.float32));
    depth.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO;
    depth.imageView = image->depth_view;
    depth.imageLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    depth.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    depth.storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    depth.clearValue.depthStencil.depth = 1.0f;
    rendering.sType = VK_STRUCTURE_TYPE_RENDERING_INFO;
    rendering.renderArea.extent = ctx->swapchain.extent;
    rendering.layerCount = 1;
    rendering.colorAttachmentCount = 1;
    rendering.pColorAttachments = &color;
    rendering.pDepthAttachment = &depth;
    vkCmdBeginRendering(cmd, &rendering);

    viewport.width = (float)ctx->swapchain.extent.width;
    viewport.height = (float)ctx->swapchain.extent.height;
    viewport.maxDepth = 1.0f;
    vkCmdSetViewport(cmd, 0, 1, &viewport);
    vkCmdSetScissor(cmd, 0, 1, &rendering.renderArea);
    ctx->active_pipeline = NULL;
    ctx->push_size = 0;
    ctx->rendered = 1;ctx->swap_pass_active=1;
    return RHI_OK;
}

static rhi_result_t rv_end_pass(void *backend)
{
    rv_t *ctx = backend;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    vkCmdEndRendering(ctx->frames[ctx->frame_index].cmd);
    ctx->swap_pass_active=0;
    rv_profile_pass_end(ctx);
    ctx->active_pipeline = NULL;
    ctx->push_size = 0;
    return RHI_OK;
}

static rhi_result_t rv_end_frame(void *backend)
{
    rv_t *ctx = backend;
    rv_frame_t *frame = &ctx->frames[ctx->frame_index];
    VkSemaphoreSubmitInfo wait = {0};
    VkSemaphoreSubmitInfo signal = {0};
    VkCommandBufferSubmitInfo command = {0};
    VkSubmitInfo2 submit = {0};
    VkPresentInfoKHR present = {0};
    rv_swap_image_t *image = ctx->headless ? NULL : &ctx->swapchain.images[ctx->image_index];
    VkResult result;
#ifdef VK_EXT_swapchain_maintenance1
    VkSwapchainPresentFenceInfoEXT present_fence = {0};
#endif

    ctx->frame_recording = 0;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if (image) rv_swap_image_barrier(ctx, ctx->rendered ?
                          VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL : VK_IMAGE_LAYOUT_UNDEFINED,
                          VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                          ctx->rendered ? VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT : 0, 0);
    if (frame->timestamps)
        vkCmdWriteTimestamp2(frame->cmd, VK_PIPELINE_STAGE_2_BOTTOM_OF_PIPE_BIT, frame->timestamps, 1);
    result = vkEndCommandBuffer(frame->cmd);
    if (result != VK_SUCCESS) {
        ctx->failed = 1;
        return rv_vk_result(ctx, result, "vkEndCommandBuffer (frame)");
    }
    if (image && image->present_pending) {
        result = vkWaitForFences(ctx->device, 1, &image->present_fence, VK_TRUE, UINT64_MAX);
        if (result == VK_SUCCESS)
            result = vkResetFences(ctx->device, 1, &image->present_fence);
        if (result != VK_SUCCESS) {
            ctx->failed = 1;
            return rv_vk_result(ctx, result, "recycle present fence");
        }
        image->present_pending = 0;
    }
    result = vkResetFences(ctx->device, 1, &frame->fence);
    if (result != VK_SUCCESS) {
        ctx->failed = 1;
        return rv_vk_result(ctx, result, "vkResetFences (frame)");
    }
    if (image) {
        wait.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
        wait.semaphore = frame->acquired;
        wait.stageMask = VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT;
        signal.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
        signal.semaphore = image->rendered;
        signal.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    }
    command.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
    command.commandBuffer = frame->cmd;
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
    if (image) {
        submit.waitSemaphoreInfoCount = 1;
        submit.pWaitSemaphoreInfos = &wait;
        submit.signalSemaphoreInfoCount = 1;
        submit.pSignalSemaphoreInfos = &signal;
    }
    submit.commandBufferInfoCount = 1;
    submit.pCommandBufferInfos = &command;
    result = vkQueueSubmit2(ctx->graphics_queue, 1, &submit, frame->fence);
    if (result != VK_SUCCESS) {
        ctx->failed = 1;
        return rv_vk_result(ctx, result, "vkQueueSubmit2 (frame)");
    }

    frame->submitted = 1;
    ctx->image_acquired = 0;
    if (!image) {
        ctx->frame_index = (ctx->frame_index + 1u) % RV_FRAME_COUNT;
        return RHI_OK;
    }
    present.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR;
#ifdef VK_EXT_swapchain_maintenance1
    if (image->present_fence) {
        present_fence.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_PRESENT_FENCE_INFO_EXT;
        present_fence.swapchainCount = 1;
        present_fence.pFences = &image->present_fence;
        present.pNext = &present_fence;
    }
#endif
    present.waitSemaphoreCount = 1;
    present.pWaitSemaphores = &image->rendered;
    present.swapchainCount = 1;
    present.pSwapchains = &ctx->swapchain.handle;
    present.pImageIndices = &ctx->image_index;
    result = vkQueuePresentKHR(ctx->graphics_queue, &present);
    if (image->present_fence) {
        /* Surface rejection still enqueues the presentation's queue operations. */
        image->present_pending = result == VK_SUCCESS || result == VK_SUBOPTIMAL_KHR ||
            result == VK_ERROR_OUT_OF_DATE_KHR || result == VK_ERROR_SURFACE_LOST_KHR;
    }
    ctx->frame_index = (ctx->frame_index + 1u) % RV_FRAME_COUNT;
    if (result == VK_ERROR_OUT_OF_DATE_KHR || result == VK_SUBOPTIMAL_KHR) {
        ctx->swapchain_stale = 1;
        return RHI_OK;
    }
    if (result != VK_SUCCESS)
        ctx->failed = 1;
    return rv_vk_result(ctx, result, "vkQueuePresentKHR");
}

static uint32_t rv_is_bindless(const void *state)
{
    const rv_t *v = state;
    return v->bindless;
}

static rhi_result_t rv_set_pipeline(void *state, rhi_pipeline_t handle)
{
    rv_t *v = state;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_pipeline_t *pipeline = rv_find_pipeline(v, handle);
    VkCommandBuffer cmd = v->frames[v->frame_index].cmd;

    if (!pipeline) return RHI_ERROR_INVALID_HANDLE;
    const uint32_t depth_only=v->target_active&&!v->target_active_color;
    const VkFormat format=v->target_active?v->target_active->color_format:v->surface_format;
    if(pipeline->depth_only!=depth_only||(!depth_only&&pipeline->color_format!=format))
        return RHI_ERROR_INVALID_STATE;
    v->active_pipeline = pipeline;
    v->push_size = 0;
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline->pipeline);
    if (v->bindless) {
        vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS,
                                pipeline->layout, 0, 1, &v->resources.set, 0, NULL);
    }
    return RHI_OK;
}

static rhi_result_t rv_push_constants(void *state, const void *data, uint32_t size)
{
    rv_t *v = state;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if (size != v->active_pipeline->push_size) return RHI_ERROR_INVALID_ARGUMENT;
    if (size) memcpy(v->push_data, data, size);
    v->push_size = size;
    return RHI_OK;
}

static rhi_result_t rv_resolve_descriptor(rv_t *v, const rhi_auto_bind_t *entry,
                                         VkWriteDescriptorSet *write,
                                         VkDescriptorBufferInfo *buffer_info,
                                         VkDescriptorImageInfo *image_info)
{
    uint32_t handle;
    memcpy(&handle, v->push_data + entry->push_offset, sizeof handle);
    *write = (VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
        .dstBinding = entry->slot,
        .descriptorCount = 1
    };

    switch (entry->resource_type) {
    case RHI_RESOURCE_BUFFER: {
        const rv_buffer_t *buffer = rv_find_buffer(v, handle);
        if (!buffer) return RHI_ERROR_INVALID_HANDLE;
        *buffer_info = (VkDescriptorBufferInfo){
            .buffer = buffer->buffer, .offset = buffer->offset, .range = buffer->size
        };
        write->descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
        write->pBufferInfo = buffer_info;
        break;
    }
    case RHI_RESOURCE_TEXTURE: {
        const rv_texture_t *texture = rv_find_texture(v, handle);
        if (!texture) return RHI_ERROR_INVALID_HANDLE;
        if (texture->depth_owner &&
            texture->depth_owner->depth_layout != VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL)
            return RHI_ERROR_INVALID_STATE;
        if (texture->color_owner &&
            texture->color_owner->layout != VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL)
            return RHI_ERROR_INVALID_STATE;
        *image_info = (VkDescriptorImageInfo){
            .imageView = texture->view, .imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
        };
        write->descriptorType = VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE;
        write->pImageInfo = image_info;
        break;
    }
    case RHI_RESOURCE_SAMPLER: {
        const rv_sampler_t *sampler = rv_find_sampler(v, handle);
        if (!sampler) return RHI_ERROR_INVALID_HANDLE;
        *image_info = (VkDescriptorImageInfo){ .sampler = sampler->sampler };
        write->descriptorType = VK_DESCRIPTOR_TYPE_SAMPLER;
        write->pImageInfo = image_info;
        break;
    }
    default:
        return RHI_ERROR_INVALID_ARGUMENT;
    }
    return RHI_OK;
}

static size_t rv_fallback_hash(VkDescriptorSetLayout layout,const uint32_t*handles,uint32_t count)
{
    uint64_t hash=(uint64_t)(uintptr_t)layout;
    for(uint32_t i=0;i<count;++i)hash=(hash^handles[i])*UINT64_C(1099511628211);
    hash^=hash>>32;return (size_t)hash;
}
static rv_fallback_entry_t*rv_fallback_lookup(rv_fallback_entry_t*table,size_t capacity,
                                              VkDescriptorSetLayout layout,const uint32_t*handles,uint32_t count)
{
    if(!capacity)return NULL;
    size_t slot=rv_fallback_hash(layout,handles,count)%capacity;
    for(size_t i=0;i<capacity;++i){
        rv_fallback_entry_t*e=table+slot;
        if(!e->set||(e->layout==layout&&e->count==count&&!memcmp(e->handles,handles,count*sizeof(uint32_t))))return e;
        slot=(slot+1)%capacity;
    }
    return NULL;
}
static rhi_result_t rv_fallback_grow(rv_frame_resources_t*f)
{
    size_t n=f->fallback_cache_capacity?f->fallback_cache_capacity*2:RV_FALLBACK_CACHE_CAPACITY;
    if(n<f->fallback_cache_capacity||n>SIZE_MAX/sizeof(rv_fallback_entry_t))return RHI_ERROR_LIMIT;
    rv_fallback_entry_t*next=calloc(n,sizeof *next);
    if(!next)return RHI_ERROR_OUT_OF_MEMORY;
    for(size_t i=0;i<f->fallback_cache_capacity;++i){
        const rv_fallback_entry_t*old=f->fallback_cache+i;
        if(!old->set)continue;
        rv_fallback_entry_t*e=rv_fallback_lookup(next,n,old->layout,old->handles,old->count);
        if(!e){free(next);return RHI_ERROR_LIMIT;}
        *e=*old;
    }
    free(f->fallback_cache);f->fallback_cache=next;f->fallback_cache_capacity=n;
    return RHI_OK;
}
static rhi_result_t rv_record_draw(void *state, uint32_t vertex_count, uint32_t first_vertex, uint32_t groups,
                                  const rv_buffer_t *indices, int32_t base_vertex,
                                  uint32_t instance_count, uint32_t first_instance, VkBuffer indirect_args)
{
    rv_t *v = state;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_pipeline_t *pipeline = v->active_pipeline;
    rv_frame_t *frame = &v->frames[v->frame_index];
    VkWriteDescriptorSet writes[RHI_MAX_AUTO_BIND];
    VkDescriptorBufferInfo buffers[RHI_MAX_AUTO_BIND];
    VkDescriptorImageInfo images[RHI_MAX_AUTO_BIND];
    uint32_t i;

    if (pipeline->mesh && (!groups || indices)) return RHI_ERROR_INVALID_STATE;
    if (pipeline->mesh && groups > v->max_mesh_groups) return RHI_ERROR_LIMIT;
    if (v->push_size != pipeline->push_size) return RHI_ERROR_INVALID_STATE;
    for (i = 0; i < pipeline->auto_bind_count; ++i) {
        if (v->target_active && pipeline->auto_bind[i].resource_type == RHI_RESOURCE_TEXTURE) {
            uint32_t sampled_target;
            const rhi_auto_bind_t *entry = &pipeline->auto_bind[i];
            if (entry->push_offset > v->push_size ||
                v->push_size - entry->push_offset < sizeof sampled_target)
                return RHI_ERROR_INVALID_ARGUMENT;
            memcpy(&sampled_target, v->push_data + entry->push_offset,
                   sizeof sampled_target);
            if (sampled_target == v->target_active->texture ||
                sampled_target == v->target_active->depth_texture)
                return RHI_ERROR_INVALID_STATE;
        }
        rhi_result_t result = rv_resolve_descriptor(v, &pipeline->auto_bind[i],
                                                    &writes[i], &buffers[i], &images[i]);
        if (result != RHI_OK) return result;
    }

    if (!v->bindless && pipeline->auto_bind_count) {
        uint32_t handles[RHI_MAX_AUTO_BIND];
        rv_frame_resources_t*f=&frame->resources;
        /* Every resource is still validated above, including cache hits. */
        for(i=0;i<pipeline->auto_bind_count;++i)
            memcpy(handles+i,v->push_data+pipeline->auto_bind[i].push_offset,sizeof(uint32_t));
        rv_fallback_entry_t*entry=rv_fallback_lookup(f->fallback_cache,f->fallback_cache_capacity,
                                                      pipeline->set_layout,handles,pipeline->auto_bind_count);
        if(!entry||(!entry->set&&f->descriptor_sets_used>=f->fallback_cache_capacity/2)){
            rhi_result_t result=rv_fallback_grow(f);
            if(result!=RHI_OK)return result;
            entry=rv_fallback_lookup(f->fallback_cache,f->fallback_cache_capacity,
                                      pipeline->set_layout,handles,pipeline->auto_bind_count);
        }
        if(!entry)return RHI_ERROR_LIMIT;
        if(!entry->set){
            VkDescriptorSet set;
            rhi_result_t result=rv_allocate_fallback_set(v,f,pipeline->set_layout,&set);
            if(result!=RHI_OK)return result;
            for(i=0;i<pipeline->auto_bind_count;++i)writes[i].dstSet=set;
            vkUpdateDescriptorSets(v->device,pipeline->auto_bind_count,writes,0,NULL);
            entry->layout=pipeline->set_layout;entry->count=pipeline->auto_bind_count;
            memcpy(entry->handles,handles,entry->count*sizeof(uint32_t));entry->set=set;
            ++f->descriptor_sets_used;
        }
        vkCmdBindDescriptorSets(frame->cmd,VK_PIPELINE_BIND_POINT_GRAPHICS,
                                pipeline->layout,0,1,&entry->set,0,NULL);
    }

    if (v->push_size) {
        vkCmdPushConstants(frame->cmd, pipeline->layout,
                           rv_graphics_stages(v),
                           0, v->push_size, v->push_data);
    }
    if (pipeline->mesh) v->draw_mesh(frame->cmd, groups, 1, 1);
    else if (indices) {
        vkCmdBindIndexBuffer(frame->cmd, indices->buffer, indices->offset, VK_INDEX_TYPE_UINT32);
        if(indirect_args)vkCmdDrawIndexedIndirect(frame->cmd,indirect_args,0,1,sizeof(VkDrawIndexedIndirectCommand));
        else vkCmdDrawIndexed(frame->cmd, vertex_count, instance_count, first_vertex, base_vertex, first_instance);
    } else vkCmdDraw(frame->cmd, vertex_count, instance_count, first_vertex, first_instance);
    return RHI_OK;
}

static rhi_result_t rv_draw(void *state, uint32_t vertex_count, uint32_t first_vertex)
{
    return rv_record_draw(state, vertex_count, first_vertex, 0, NULL, 0, 1, 0, VK_NULL_HANDLE);
}

static rhi_result_t rv_draw_indexed(void *state, rhi_buffer_t handle, uint32_t count,
                                    uint32_t first, int32_t base_vertex,
                                    uint32_t instances, uint32_t first_instance)
{
    rv_t *v = state;
    const rv_buffer_t *indices = rv_find_buffer(v, handle);
    const uint64_t end = (uint64_t)first + count;
    if (!indices) return RHI_ERROR_INVALID_HANDLE;
    if ((indices->offset & 3u) || end > indices->size / sizeof(uint32_t))
        return RHI_ERROR_INVALID_ARGUMENT;
    return rv_record_draw(state, count, first, 0, indices, base_vertex, instances, first_instance, VK_NULL_HANDLE);
}

static rhi_result_t rv_draw_mesh(void *state, uint32_t groups, uint32_t vertices)
{
    return rv_record_draw(state, vertices, 0, groups, NULL, 0, 1, 0, VK_NULL_HANDLE);
}

#include "rhi_vulkan_targets.h"
#include "rhi_vulkan_resident.h"
#include "rhi_vulkan_compaction.h"

static uint32_t rv_pipeline_live(void *state, uint32_t handle)
{
    return rv_find_pipeline(state, handle) != NULL;
}

const rhi_backend_t *rhi_vulkan_backend(void)
{
    static const rhi_backend_ext_t backend = {
        .targets = &rv_targets,
        .capabilities = rv_capabilities,
        .stats = rv_stats,
        .name = rv_name,
        .marker = rv_marker,
        .compute_create = rv_compute_create,
        .compute_run = rv_compute_run,
        .compute_destroy = rv_compute_destroy,
        .mesh_create = rv_create_mesh,
        .mesh_draw = rv_draw_mesh,
        .pipeline_live = rv_pipeline_live,
        .spirv_file_reload = 1,
        .cache_identity = rv_cache_identity,
        .resident_compute = &rv_resident_backend,
        .compacted_draw = &rv_compacted_backend,
        .texture_chain = rv_create_texture_chain,
        .draw_indexed = rv_draw_indexed,
        .create_raster_pipeline = rv_create_raster_pipeline,
        .update_buffer = rv_update_buffer,
        .create_target_raster_pipeline = rv_create_target_raster_pipeline,
        .core = {
        .abi_version = RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION,
        .init = rv_init,
        .shutdown = rv_shutdown,
        .is_bindless = rv_is_bindless,
        .create_buffer = rv_create_buffer,
        .create_texture = rv_create_texture,
        .create_sampler = rv_create_sampler,
        .create_pipeline = rv_create_pipeline,
        .destroy_buffer = rv_destroy_buffer,
        .destroy_texture = rv_destroy_texture,
        .destroy_sampler = rv_destroy_sampler,
        .destroy_pipeline = rv_destroy_pipeline,
        .upload_buffer = rv_upload_buffer,
        .begin_frame = rv_begin_frame,
        .begin_pass = rv_begin_pass,
        .set_pipeline = rv_set_pipeline,
        .push_constants = rv_push_constants,
        .draw = rv_draw,
        .end_pass = rv_end_pass,
        .end_frame = rv_end_frame
        }
    };
    return &backend.core;
}
