#include "rhi_targets.h"

#include <limits.h>

uint32_t hue_render_target_capabilities(void *device)
{
    return rhi_target_capabilities(device);
}

int32_t hue_render_create_target(void *device, uint32_t width, uint32_t height,
                                 uint32_t sampled, uint32_t format,
                                 uint32_t *out_target, uint32_t *out_texture)
{
    const rhi_target_desc_t desc = { width, height, sampled, format };
    if (!out_target || !out_texture) return RHI_ERROR_INVALID_ARGUMENT;
    *out_target = 0;
    *out_texture = 0;
    return rhi_create_target(device, &desc, out_target, out_texture);
}

int32_t hue_render_begin_target(void *device, uint32_t target,
                                float red, float green, float blue, float alpha)
{
    const float clear[4] = { red, green, blue, alpha };
    return rhi_begin_target(device, target, clear);
}

int32_t hue_render_begin_target_pass(void *device, uint32_t target,
                                     const rhi_target_pass_desc_t *desc)
{
    return rhi_begin_target_pass(device, target, desc);
}

int32_t hue_render_end_target(void *device)
{
    return rhi_end_target(device);
}

uint32_t hue_render_target_texture(void *device, uint32_t target)
{
    return rhi_target_texture(device, target);
}

int32_t hue_render_target_readback(void *device, uint32_t target,
                                   uint8_t *pixels, uint64_t size, uint32_t row_pitch)
{
    rhi_target_readback_desc_t desc;
    if (size > SIZE_MAX) return RHI_ERROR_LIMIT;
    desc.pixels = pixels;
    desc.size = (size_t)size;
    desc.row_pitch = row_pitch;
    return rhi_target_readback(device, target, &desc);
}

int32_t hue_render_destroy_target(void *device, uint32_t target)
{
    return rhi_destroy_target(device, target);
}


int32_t hue_render_create_target_with_depth(void *device, uint32_t width, uint32_t height,
    uint32_t sampled, uint32_t format, uint32_t *out_target, uint32_t *out_color, uint32_t *out_depth)
{
    const rhi_target_desc_t desc = { width, height, sampled, format };
    return rhi_create_target_with_depth(device, &desc, out_target, out_color, out_depth);
}
