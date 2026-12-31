#ifndef HUE_RHI_VULKAN_TARGETS_H
#define HUE_RHI_VULKAN_TARGETS_H

/* Include this after rv_t, rv_find_texture and the Vulkan resource helpers in
 * rhi_vulkan.c. The host adds rv_target_t targets[RV_TARGET_CAPACITY],
 * rv_target_t *target_active and rhi_target_t target_active_handle to rv_t. */
#include "rhi_targets.h"

#define RV_TARGET_CAPACITY 64u

#ifndef HUE_RV_TARGET_TYPE_DEFINED
#define HUE_RV_TARGET_TYPE_DEFINED
typedef struct rv_target {
    uint32_t generation;
    uint32_t retire_mask;
    rhi_texture_t texture;
    uint32_t width;
    uint32_t height;
    VkImageLayout layout;
    VkBool32 sampled;
    VkImage depth_image;
    VkDeviceMemory depth_memory;
    VkImageView depth_view;
    VkImageLayout depth_layout;
    rhi_texture_t depth_texture;
} rv_target_t;
#endif

static uint32_t rv_target_make_handle(const rv_target_t *target, uint32_t index)
{
    return (target->generation << RV_GENERATION_SHIFT) | index;
}

static rv_target_t *rv_target_find(rv_t *ctx, rhi_target_t handle)
{
    const uint32_t index = handle & RHI_HANDLE_SLOT_MASK;
    const uint32_t generation = handle >> RV_GENERATION_SHIFT;
    rv_target_t *target;
    if (index >= RV_TARGET_CAPACITY || !generation) return NULL;
    target = &ctx->targets[index];
    return target->texture && !target->retire_mask && target->generation == generation ? target : NULL;
}

static const rv_target_t *rv_target_find_const(const rv_t *ctx, rhi_target_t handle)
{
    return rv_target_find((rv_t *)ctx, handle);
}

static void rv_target_barrier(rv_t *ctx, rv_target_t *target, VkImageLayout next, uint32_t load)
{
    VkImageMemoryBarrier2 barrier = {0};
    VkDependencyInfo dependency = {0};
    const rv_texture_t *texture = rv_find_texture(ctx, target->texture);
    const VkPipelineStageFlags2 source_stage =
        target->layout == VK_IMAGE_LAYOUT_UNDEFINED ? VK_PIPELINE_STAGE_2_NONE :
        target->layout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
            ? VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT
            : VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
    const VkAccessFlags2 source_access =
        target->layout == VK_IMAGE_LAYOUT_UNDEFINED ? 0 :
        target->layout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
            ? VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT
            : VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    const VkPipelineStageFlags2 target_stage =
        next == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
            ? VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT
            : VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
    const VkAccessFlags2 target_access =
        next == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
            ? VK_ACCESS_2_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT
            : VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    if (!texture) return;
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    /* LOAD must preserve the stored attachment, including its actual producer
     * even when there was no intervening sampled read. */
    barrier.srcStageMask = source_stage | (load ? VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT : 0);
    barrier.srcAccessMask = source_access | (load ? VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT : 0);
    barrier.dstStageMask = target_stage;
    barrier.dstAccessMask = target_access;
    barrier.oldLayout = target->layout;
    barrier.newLayout = next;
    barrier.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = texture->image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.subresourceRange.levelCount = 1;
    barrier.subresourceRange.layerCount = 1;
    dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.imageMemoryBarrierCount = 1;
    dependency.pImageMemoryBarriers = &barrier;
    vkCmdPipelineBarrier2(ctx->frames[ctx->frame_index].cmd, &dependency);
    target->layout = next;
}

/* Create an image in the normal texture pool. The returned texture handle is
 * intentionally ordinary, so bindless and auto-bind shaders need no
 * target-specific resource binding. */
static rhi_result_t rv_target_create_image(rv_t *ctx, const rhi_target_desc_t *desc,
                                           VkFormat format, rv_target_t *target,
                                           rhi_texture_t *out_texture)
{
    rv_resources_t *resources = &ctx->resources;
    rv_texture_t *slot;
    VkImageCreateInfo create = {0};
    VkImageViewCreateInfo view = {0};
    VkImageFormatProperties limits;
    VkMemoryRequirements requirements;
    VkDescriptorImageInfo descriptor = {0};
    uint32_t index;
    rhi_result_t result;
    if(resources->retired_textures||resources->retired_targets){
        uint32_t pending;
        result=rv_poll_resource_frames(ctx,&pending);
        if(result!=RHI_OK)return result;
    }
    for (index = 0; index < RV_TEXTURE_CAPACITY; ++index) {
        if (!resources->textures[index].view &&
            resources->textures[index].generation < RV_MAX_GENERATION)
            break;
    }
    if (index == RV_TEXTURE_CAPACITY) return RHI_ERROR_LIMIT;
    create.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    create.imageType = VK_IMAGE_TYPE_2D;
    create.format = format;
    create.extent.width = desc->width;
    create.extent.height = desc->height;
    create.extent.depth = 1;
    create.mipLevels = 1;
    create.arrayLayers = 1;
    create.samples = VK_SAMPLE_COUNT_1_BIT;
    create.tiling = VK_IMAGE_TILING_OPTIMAL;
    create.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT |
                   VK_IMAGE_USAGE_SAMPLED_BIT;
    create.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    create.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    result = rv_vk_result(ctx, vkGetPhysicalDeviceImageFormatProperties(
        ctx->physical, create.format, create.imageType, create.tiling,
        create.usage, create.flags, &limits), "vkGetPhysicalDeviceImageFormatProperties (target)");
    if (result != RHI_OK) return result;
    if (desc->width > limits.maxExtent.width || desc->height > limits.maxExtent.height)
        return RHI_ERROR_LIMIT;
    slot = &resources->textures[index];
    result = rv_vk_result(ctx, vkCreateImage(ctx->device, &create, NULL, &slot->image),
                          "vkCreateImage (target)");
    if (result != RHI_OK) return result;
    vkGetImageMemoryRequirements(ctx->device, slot->image, &requirements);
    result = rv_allocate_memory(ctx, &requirements, VK_NULL_HANDLE, slot->image, 0,
                                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &slot->memory, NULL);
    if (result != RHI_OK) goto fail;
    result = rv_vk_result(ctx, vkBindImageMemory(ctx->device, slot->image, slot->memory, 0),
                          "vkBindImageMemory (target)");
    if (result != RHI_OK) goto fail;
    view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    view.image = slot->image;
    view.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view.format = format;
    view.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    view.subresourceRange.levelCount = 1;
    view.subresourceRange.layerCount = 1;
    result = rv_vk_result(ctx, vkCreateImageView(ctx->device, &view, NULL, &slot->view),
                          "vkCreateImageView (target)");
    if (result != RHI_OK) goto fail;
    descriptor.imageView = slot->view;
    descriptor.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    rv_write_heap(ctx, RHI_RESOURCE_TEXTURE, index, NULL, &descriptor);
    slot->color_owner = target;
    *out_texture = rv_make_handle(++slot->generation, RHI_RESOURCE_TEXTURE, index);
    return RHI_OK;
fail:
    rv_drop_texture(ctx, slot);
    return result;
}

/* Internal owner teardown needs the allocation even after the public
 * sampled attachment handle has been logically invalidated. */
static rv_texture_t *rv_target_owned_texture(rv_t *ctx,rhi_texture_t handle)
{
    uint32_t index=handle&RHI_HANDLE_SLOT_MASK;
    if(!handle||rv_handle_kind(handle)!=RHI_RESOURCE_TEXTURE||index>=RV_TEXTURE_CAPACITY)return NULL;
    rv_texture_t *slot=&ctx->resources.textures[index];
    if(!slot->view||slot->generation!=rv_handle_generation(handle))return NULL;
    return slot;
}
static void rv_target_drop_depth(rv_t *ctx, rv_target_t *target)
{
    if (target->depth_texture) {
        rv_texture_t *slot = rv_target_owned_texture(ctx, target->depth_texture);
        if (slot) rv_drop_texture(ctx, slot);
        target->depth_texture = 0;
    } else {
        if (target->depth_view) vkDestroyImageView(ctx->device, target->depth_view, NULL);
        if (target->depth_image) vkDestroyImage(ctx->device, target->depth_image, NULL);
        if (target->depth_memory) vkFreeMemory(ctx->device, target->depth_memory, NULL);
    }
    target->depth_view = VK_NULL_HANDLE;
    target->depth_image = VK_NULL_HANDLE;
    target->depth_memory = VK_NULL_HANDLE;
    target->depth_layout = VK_IMAGE_LAYOUT_UNDEFINED;
}

static rhi_result_t rv_target_create_depth(rv_t *ctx, rv_target_t *target, uint32_t sampled)
{
    rv_swap_image_t depth = {0};
    rhi_result_t result;
    uint32_t index = 0;
    if (sampled) {
        VkFormatProperties properties;
        vkGetPhysicalDeviceFormatProperties(ctx->physical, ctx->depth_format, &properties);
        if (!(properties.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT))
            return RHI_ERROR_UNSUPPORTED;
        for (; index < RV_TEXTURE_CAPACITY; ++index)
            if (!ctx->resources.textures[index].view &&
                ctx->resources.textures[index].generation < RV_MAX_GENERATION) break;
        if (index == RV_TEXTURE_CAPACITY) return RHI_ERROR_LIMIT;
    }
    result = rv_create_depth_image(ctx, (VkExtent2D){ target->width, target->height }, &depth, sampled);
    if (result != RHI_OK) {
        if (depth.depth_view) vkDestroyImageView(ctx->device, depth.depth_view, NULL);
        if (depth.depth_image) vkDestroyImage(ctx->device, depth.depth_image, NULL);
        if (depth.depth_memory) vkFreeMemory(ctx->device, depth.depth_memory, NULL);
        return result;
    }
    target->depth_image = depth.depth_image;
    target->depth_memory = depth.depth_memory;
    target->depth_view = depth.depth_view;
    target->depth_layout = VK_IMAGE_LAYOUT_UNDEFINED;
    if (sampled) {
        rv_texture_t *slot = &ctx->resources.textures[index];
        VkDescriptorImageInfo descriptor = {0};
        slot->image = depth.depth_image;
        slot->memory = depth.depth_memory;
        slot->view = depth.depth_view;
        slot->depth_owner = target;
        descriptor.imageView = slot->view;
        descriptor.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        rv_write_heap(ctx, RHI_RESOURCE_TEXTURE, index, NULL, &descriptor);
        target->depth_texture = rv_make_handle(++slot->generation, RHI_RESOURCE_TEXTURE, index);
    }
    return RHI_OK;
}

static rhi_result_t rv_target_create_common(void *state, const rhi_target_desc_t *desc,
                                     rhi_target_t *out_target, rhi_texture_t *out_texture, rhi_texture_t *out_depth)
{
    rv_t *ctx = state;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_target_t *target;
    uint32_t index;
    rhi_result_t result;
    if (!desc || !out_target || !out_texture || !desc->width || !desc->height ||
        desc->color_format > RHI_TARGET_FORMAT_R8_UNORM ||
        (desc->color_format == RHI_TARGET_FORMAT_R8_UNORM && out_depth))
        return RHI_ERROR_INVALID_ARGUMENT;
    const VkFormat format = rv_target_color_format(ctx,desc->color_format);
    if (format==VK_FORMAT_UNDEFINED) return RHI_ERROR_UNSUPPORTED;
    if(ctx->resources.retired_targets){
        uint32_t pending;
        result=rv_poll_resource_frames(ctx,&pending);
        if(result!=RHI_OK)return result;
    }
    for (index = 0; index < RV_TARGET_CAPACITY; ++index) {
        if (!ctx->targets[index].texture && ctx->targets[index].generation < RV_MAX_GENERATION)
            break;
    }
    if (index == RV_TARGET_CAPACITY) return RHI_ERROR_LIMIT;
    target = &ctx->targets[index];
    result = rv_target_create_image(ctx, desc, format, target, &target->texture);
    if (result != RHI_OK) return result;
    target->width = desc->width;
    target->height = desc->height;
    target->color_format = format;
    /* R8 has no private depth allocation. The texture's owner layout guard
     * rejects sampling until target_end stores/transitions the attachment. */
    if (format != VK_FORMAT_R8_UNORM) {
        result = rv_target_create_depth(ctx, target, out_depth != NULL);
        if (result != RHI_OK) {
            rv_texture_t *texture = rv_find_texture(ctx, target->texture);
            if (texture) rv_drop_texture(ctx, texture);
            target->texture = 0;
            return result;
        }
    }
    target->sampled = desc->sampled != 0;
    target->layout = VK_IMAGE_LAYOUT_UNDEFINED;
    ++target->generation;
    *out_target = rv_target_make_handle(target, index);
    *out_texture = target->texture;
    if (out_depth) *out_depth = target->depth_texture;
    return RHI_OK;
}

static rhi_result_t rv_target_create(void *state, const rhi_target_desc_t *desc,
                                     rhi_target_t *out_target, rhi_texture_t *out_texture)
{
    return rv_target_create_common(state, desc, out_target, out_texture, NULL);
}

static rhi_result_t rv_target_create_with_depth(void *state, const rhi_target_desc_t *desc,
                                     rhi_target_t *out_target, rhi_texture_t *out_texture,
                                     rhi_texture_t *out_depth)
{
    return rv_target_create_common(state, desc, out_target, out_texture, out_depth);
}

/* Target slot, color and optional sampled depth are reclaimed together. */
static void rv_drop_target(rv_t *ctx,rv_target_t *target)
{
    rv_target_drop_depth(ctx,target);
    rv_texture_t *texture=rv_target_owned_texture(ctx,target->texture);
    if(texture)rv_drop_texture(ctx,texture);
    target->texture=0;
    target->retire_mask=0;
}

static void rv_reap_target_frame(rv_t *ctx,uint32_t frame_index)
{
    const uint32_t completed=1u<<frame_index;
    for(uint32_t i=0;i<RV_TARGET_CAPACITY;++i){
        rv_target_t *target=&ctx->targets[i];
        if(!(target->retire_mask&completed))continue;
        target->retire_mask&=~completed;
        if(!target->retire_mask){
            rv_drop_target(ctx,target);
            if(!--ctx->resources.retired_targets)break;
        }
    }
}

static rhi_result_t rv_target_destroy(void *state,rhi_target_t handle)
{
    rv_t *ctx=state;
    rv_target_t *target=rv_target_find(ctx,handle);
    if(!target)return RHI_ERROR_INVALID_HANDLE;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(ctx->target_active==target)return RHI_ERROR_INVALID_STATE;
    rv_texture_t *color=rv_target_owned_texture(ctx,target->texture);
    rv_texture_t *depth=target->depth_texture?rv_target_owned_texture(ctx,target->depth_texture):NULL;
    if(!color||(target->depth_texture&&!depth))return RHI_ERROR_INVALID_HANDLE;
    uint32_t pending=0;
    rhi_result_t result=rv_poll_resource_frames(ctx,&pending);
    if(result!=RHI_OK)return result;
    if(pending){
        target->retire_mask=pending;
        color->retire_mask=RV_TARGET_TEXTURE_RETIRED;
        if(depth)depth->retire_mask=RV_TARGET_TEXTURE_RETIRED;
        ++ctx->resources.retired_targets;
    }else rv_drop_target(ctx,target);
    return RHI_OK;
}

static void rv_target_depth_barrier(rv_t *ctx, rv_target_t *target, VkImageLayout next, uint32_t load)
{
    VkImageMemoryBarrier2 barrier = {0};
    VkDependencyInfo dependency = {0};
    const VkPipelineStageFlags2 tests = VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT |
                                       VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT;
    const VkAccessFlags2 depth_access = VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT |
                                       VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    barrier.oldLayout = target->depth_layout;
    barrier.newLayout = next;
    if (barrier.oldLayout == VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL) {
        barrier.srcStageMask = tests;
        barrier.srcAccessMask = depth_access;
    } else if (barrier.oldLayout == VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL) {
        barrier.srcStageMask = VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
        barrier.srcAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    }
    if(load){barrier.srcStageMask|=tests;barrier.srcAccessMask|=VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;}
    if (next == VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL) {
        barrier.dstStageMask = tests;
        barrier.dstAccessMask = depth_access;
    } else {
        barrier.dstStageMask = VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
        barrier.dstAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    }
    barrier.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = target->depth_image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
    barrier.subresourceRange.levelCount = 1;
    barrier.subresourceRange.layerCount = 1;
    dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.imageMemoryBarrierCount = 1;
    dependency.pImageMemoryBarriers = &barrier;
    vkCmdPipelineBarrier2(ctx->frames[ctx->frame_index].cmd, &dependency);
    target->depth_layout = next;
}

static rhi_result_t rv_target_begin_common(void *state, rhi_target_t handle,
    const float clear_color[4],const rhi_target_pass_desc_t *pass)
{
    rv_t *ctx = state;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_target_t *target = rv_target_find(ctx, handle);
    const rv_texture_t *texture;
    VkRenderingAttachmentInfo color = {0};
    VkRenderingAttachmentInfo depth = {0};
    VkRenderingInfo rendering = {0};
    VkViewport viewport = {0};
    VkRect2D area = {0};
    if (!target) return RHI_ERROR_INVALID_HANDLE;
    if (!clear_color) return RHI_ERROR_INVALID_ARGUMENT;
    if (ctx->target_active || !ctx->frame_recording || ctx->rendered)
        return RHI_ERROR_INVALID_STATE;
    const uint32_t color_op=pass?pass->color_op:RHI_ATTACHMENT_CLEAR;
    const uint32_t depth_op=pass?pass->depth_op:target->depth_image?RHI_ATTACHMENT_CLEAR:RHI_ATTACHMENT_OMIT;
    const uint32_t use_color=color_op!=RHI_ATTACHMENT_OMIT;
    const uint32_t use_depth=depth_op!=RHI_ATTACHMENT_OMIT;
    if(pass){
        if(color_op>RHI_ATTACHMENT_LOAD||depth_op>RHI_ATTACHMENT_LOAD||(!use_color&&!use_depth))
            return RHI_ERROR_INVALID_ARGUMENT;
        if(color_op==RHI_ATTACHMENT_CLEAR)for(unsigned i=0;i<4;++i)
            if(!(clear_color[i]>=0.0f&&clear_color[i]<=1.0f))return RHI_ERROR_INVALID_ARGUMENT;
        if(depth_op==RHI_ATTACHMENT_CLEAR&&!(pass->depth_clear>=0.0f&&pass->depth_clear<=1.0f))
            return RHI_ERROR_INVALID_ARGUMENT;
        if(target->color_format==VK_FORMAT_R8_UNORM){
            if(use_depth||!use_color)return RHI_ERROR_INVALID_ARGUMENT;
            const uint32_t needed=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_LOAD_PRESERVE;
            if((ctx->target_caps&needed)!=needed)return RHI_ERROR_UNSUPPORTED;
        }else{
            if(!use_depth)return RHI_ERROR_INVALID_ARGUMENT;
            const uint32_t needed=RHI_TARGET_CAP_DEPTH_ONLY_D32|
                (use_color||depth_op==RHI_ATTACHMENT_LOAD?RHI_TARGET_CAP_LOAD_PRESERVE:0u);
            if((ctx->target_caps&needed)!=needed||ctx->depth_format!=VK_FORMAT_D32_SFLOAT||
               !target->depth_texture||!target->depth_image||!target->depth_view)
                return RHI_ERROR_UNSUPPORTED;
        }
        if((color_op==RHI_ATTACHMENT_LOAD&&target->layout!=VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL)||
           (depth_op==RHI_ATTACHMENT_LOAD&&target->depth_layout!=VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL))
            return RHI_ERROR_INVALID_STATE;
    }
    texture = rv_find_texture(ctx, target->texture);
    if (!texture) return RHI_ERROR_INVALID_HANDLE;
    rv_profile_pass_begin(ctx, handle);
    if(use_color)rv_target_barrier(ctx,target,VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,color_op==RHI_ATTACHMENT_LOAD);
    if(use_depth)rv_target_depth_barrier(ctx,target,VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,depth_op==RHI_ATTACHMENT_LOAD);
    color.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO;
    color.imageView = texture->view;
    color.imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    color.loadOp = color_op==RHI_ATTACHMENT_LOAD?VK_ATTACHMENT_LOAD_OP_LOAD:VK_ATTACHMENT_LOAD_OP_CLEAR;
    color.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    if(color_op==RHI_ATTACHMENT_CLEAR)
        memcpy(color.clearValue.color.float32, clear_color, sizeof(color.clearValue.color.float32));
    depth.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO;
    depth.imageView = target->depth_view;
    depth.imageLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    depth.loadOp = depth_op==RHI_ATTACHMENT_LOAD?VK_ATTACHMENT_LOAD_OP_LOAD:VK_ATTACHMENT_LOAD_OP_CLEAR;
    depth.storeOp = target->depth_texture ? VK_ATTACHMENT_STORE_OP_STORE : VK_ATTACHMENT_STORE_OP_DONT_CARE;
    depth.clearValue.depthStencil.depth = pass&&depth_op==RHI_ATTACHMENT_CLEAR?pass->depth_clear:1.0f;
    area.extent.width = target->width;
    area.extent.height = target->height;
    rendering.sType = VK_STRUCTURE_TYPE_RENDERING_INFO;
    rendering.renderArea = area;
    rendering.layerCount = 1;
    rendering.colorAttachmentCount = use_color?1u:0u;
    rendering.pColorAttachments = use_color?&color:NULL;
    rendering.pDepthAttachment = use_depth?&depth:NULL;
    vkCmdBeginRendering(ctx->frames[ctx->frame_index].cmd, &rendering);
    viewport.width = (float)target->width;
    viewport.height = (float)target->height;
    viewport.maxDepth = 1.0f;
    vkCmdSetViewport(ctx->frames[ctx->frame_index].cmd, 0, 1, &viewport);
    vkCmdSetScissor(ctx->frames[ctx->frame_index].cmd, 0, 1, &area);
    ctx->target_active = target;
    ctx->target_active_handle = handle;
    ctx->target_active_color=use_color;ctx->target_active_depth=use_depth;
    ctx->active_pipeline = NULL;
    ctx->push_size = 0;
    return RHI_OK;
}

static rhi_result_t rv_target_begin(void *state,rhi_target_t handle,const float clear_color[4])
{return rv_target_begin_common(state,handle,clear_color,NULL);}
static rhi_result_t rv_target_begin_pass(void *state,rhi_target_t handle,const rhi_target_pass_desc_t *pass)
{return pass?rv_target_begin_common(state,handle,pass->color_clear,pass):RHI_ERROR_INVALID_ARGUMENT;}

static rhi_result_t rv_target_end(void *state)
{
    rv_t *ctx = state;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if (!ctx->target_active) return RHI_ERROR_INVALID_STATE;
    vkCmdEndRendering(ctx->frames[ctx->frame_index].cmd);
    if(ctx->target_active_color)rv_target_barrier(ctx,ctx->target_active,VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,0);
    if(ctx->target_active_depth&&ctx->target_active->depth_texture)
        rv_target_depth_barrier(ctx,ctx->target_active,VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,0);
    rv_profile_pass_end(ctx);
    ctx->target_active = NULL;
    ctx->target_active_handle = 0;
    ctx->target_active_color=ctx->target_active_depth=0;
    ctx->active_pipeline = NULL;
    ctx->push_size = 0;
    return RHI_OK;
}

static rhi_result_t rv_target_copy_to_host(rv_t *ctx, rv_target_t *target,
                                           rhi_target_readback_desc_t *desc)
{
    const rv_texture_t *texture = rv_find_texture(ctx, target->texture);
    rv_mapped_buffer_t staging = {0};
    VkCommandBuffer cmd = ctx->resources.transfer_cmd;
    VkCommandBufferBeginInfo begin = {0};
    VkCommandBufferSubmitInfo command = {0};
    VkSubmitInfo2 submit = {0};
    VkBufferImageCopy copy = {0};
    VkImageMemoryBarrier2 barrier = {0};
    VkDependencyInfo dependency = {0};
    VkResult native;
    size_t bytes;
    size_t row_bytes;
    rhi_result_t result;
    if (!texture) return RHI_ERROR_INVALID_HANDLE;
    if(ctx->failed||ctx->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if (target->layout == VK_IMAGE_LAYOUT_UNDEFINED) return RHI_ERROR_INVALID_STATE;
    const uint32_t bpp=target->color_format==VK_FORMAT_R8_UNORM?1u:
        target->color_format==VK_FORMAT_R16G16B16A16_SFLOAT?8u:4u;
    if (!desc->row_pitch || target->width > UINT32_MAX / bpp ||
        (desc->row_pitch % bpp) != 0u || desc->row_pitch < target->width * bpp ||
        (size_t)desc->row_pitch > SIZE_MAX / target->height)
        return RHI_ERROR_INVALID_ARGUMENT;
    row_bytes = (size_t)target->width * bpp;
    bytes = (size_t)desc->row_pitch * target->height;
    if (bytes > desc->size || bytes > RHI_TARGET_MAX_READBACK_BYTES)
        return RHI_ERROR_LIMIT;
    native = vkDeviceWaitIdle(ctx->device);
    if (native != VK_SUCCESS) {
        ctx->failed=1;
        return rv_vk_result(ctx, native, "vkDeviceWaitIdle (target readback)");
    }
    result = rv_make_mapped_buffer(ctx, bytes, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &staging);
    if (result != RHI_OK) return result;
    native = vkResetCommandPool(ctx->device, ctx->resources.transfer_pool, 0);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx, native, "vkResetCommandPool (target readback)");
        goto done;
    }
    begin.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    native = vkBeginCommandBuffer(cmd, &begin);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx, native, "vkBeginCommandBuffer (target readback)");
        goto done;
    }
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    barrier.srcStageMask = target->layout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
        ? VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT : VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
    barrier.srcAccessMask = target->layout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
        ? VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT : VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    barrier.dstStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
    barrier.dstAccessMask = VK_ACCESS_2_TRANSFER_READ_BIT;
    barrier.oldLayout = target->layout;
    barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = texture->image;
    barrier.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.subresourceRange.levelCount = 1;
    barrier.subresourceRange.layerCount = 1;
    dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    dependency.imageMemoryBarrierCount = 1;
    dependency.pImageMemoryBarriers = &barrier;
    vkCmdPipelineBarrier2(cmd, &dependency);
    copy.bufferRowLength = desc->row_pitch / bpp;
    copy.bufferImageHeight = target->height;
    copy.imageSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    copy.imageSubresource.layerCount = 1;
    copy.imageExtent.width = target->width;
    copy.imageExtent.height = target->height;
    copy.imageExtent.depth = 1;
    vkCmdCopyImageToBuffer(cmd, texture->image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           staging.buffer, 1, &copy);
    barrier.srcStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
    barrier.srcAccessMask = VK_ACCESS_2_TRANSFER_READ_BIT;
    barrier.dstStageMask = VK_PIPELINE_STAGE_2_ALL_GRAPHICS_BIT;
    barrier.dstAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.newLayout = target->layout;
    vkCmdPipelineBarrier2(cmd, &dependency);
    native = vkEndCommandBuffer(cmd);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx, native, "vkEndCommandBuffer (target readback)");
        goto done;
    }
    native = vkResetFences(ctx->device, 1, &ctx->resources.transfer_fence);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx, native, "vkResetFences (target readback)");
        goto done;
    }
    command.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
    command.commandBuffer = cmd;
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
    submit.commandBufferInfoCount = 1;
    submit.pCommandBufferInfos = &command;
    native = vkQueueSubmit2(ctx->graphics_queue, 1, &submit, ctx->resources.transfer_fence);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx, native, "vkQueueSubmit2 (target readback)");
        goto done;
    }
    native = vkWaitForFences(ctx->device, 1, &ctx->resources.transfer_fence, VK_TRUE, UINT64_MAX);
    if (native != VK_SUCCESS) {
        result = rv_vk_result(ctx,native,"vkWaitForFences (target readback)");
        /* Submission succeeded, but completion did not. Keep its staging
         * allocation alive until shutdown/recovery rather than freeing
         * resources while the transfer queue may still reference them. */
        ctx->resources.transfer_pending=VK_TRUE;
        ctx->resources.transfer_staging=staging;
        memset(&staging,0,sizeof staging);
        ctx->failed=1;
        goto done;
    }
    if (!staging.coherent) {
        VkMappedMemoryRange invalidate = {0};
        invalidate.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE;
        invalidate.memory = staging.memory;
        invalidate.size = VK_WHOLE_SIZE;
        native = vkInvalidateMappedMemoryRanges(ctx->device, 1, &invalidate);
        if (native != VK_SUCCESS) {
            result = rv_vk_result(ctx, native, "vkInvalidateMappedMemoryRanges (target readback)");
            goto done;
        }
    }
    if (target->color_format == VK_FORMAT_B8G8R8A8_SRGB ||
        target->color_format == VK_FORMAT_B8G8R8A8_UNORM) {
        uint32_t y;
        for (y = 0; y < target->height; ++y) {
            uint8_t *dst = (uint8_t *)desc->pixels + (size_t)y * desc->row_pitch;
            const uint8_t *src = (const uint8_t *)staging.data + (size_t)y * desc->row_pitch;
            uint32_t x;
            for (x = 0; x < target->width; ++x) {
                dst[4u * x] = src[4u * x + 2u];
                dst[4u * x + 1u] = src[4u * x + 1u];
                dst[4u * x + 2u] = src[4u * x];
                dst[4u * x + 3u] = src[4u * x + 3u];
            }
        }
    } else {
        uint32_t y;
        for (y = 0; y < target->height; ++y) {
            uint8_t *dst = (uint8_t *)desc->pixels + (size_t)y * desc->row_pitch;
            const uint8_t *src = (const uint8_t *)staging.data + (size_t)y * desc->row_pitch;
            memcpy(dst, src, row_bytes);
        }
    }
    result = RHI_OK;
done:
    rv_free_mapped_buffer(ctx, &staging);
    return result;
}

static rhi_result_t rv_target_readback(void *state, rhi_target_t handle,
                                       rhi_target_readback_desc_t *desc)
{
    /* The transfer helper is supplied by the host because its staging ring and
     * completion fence already belong to rv_resources. */
    rv_t *ctx = state;
    rv_target_t *target = rv_target_find(ctx, handle);
    if (!target) return RHI_ERROR_INVALID_HANDLE;
    if (!desc || !desc->pixels) return RHI_ERROR_INVALID_ARGUMENT;
    return rv_target_copy_to_host(ctx, target, desc);
}

static rhi_texture_t rv_target_texture(const void *state, rhi_target_t handle)
{
    const rv_t *ctx = state;
    const rv_target_t *target = rv_target_find_const(ctx, handle);
    return target ? target->texture : 0;
}

static uint32_t rv_target_capabilities(const void *state)
{
    const rv_t *ctx = state;
    return ctx?ctx->target_caps:0u;
}

static uint32_t rv_target_format_query(const void *state, rhi_target_t handle)
{
    const rv_target_t *target = rv_target_find_const(state,handle);
    if (!target) return UINT32_MAX;
    switch(target->color_format) {
    case VK_FORMAT_R8_UNORM: return RHI_TARGET_FORMAT_R8_UNORM;
    case VK_FORMAT_R8G8B8A8_UNORM: case VK_FORMAT_B8G8R8A8_UNORM: return RHI_TARGET_FORMAT_RGBA8_UNORM;
    case VK_FORMAT_R8G8B8A8_SRGB: case VK_FORMAT_B8G8R8A8_SRGB: return RHI_TARGET_FORMAT_RGBA8_SRGB;
    case VK_FORMAT_R16G16B16A16_SFLOAT: return RHI_TARGET_FORMAT_RGBA16_FLOAT;
    default: return UINT32_MAX;
    }
}

static const rhi_target_backend_t rv_targets = {
    RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION,
    rv_target_create,
    rv_target_destroy,
    rv_target_begin,
    rv_target_end,
    rv_target_readback,
    rv_target_texture,
    rv_target_create_with_depth,
    rv_target_capabilities, rv_target_format_query, rv_target_begin_pass
};

#endif
