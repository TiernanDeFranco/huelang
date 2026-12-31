#ifndef HUE_RHI_TEXTURE_CHAIN_H
#define HUE_RHI_TEXTURE_CHAIN_H

#define RHI_MAX_TEXTURE_LEVELS 32u

typedef struct rhi_texture_level {
    uint32_t width, height;
    size_t offset;
} rhi_texture_level_t;

/* Shared by facade validation and backends that need the level offsets. */
static inline rhi_result_t rhi_texture_chain_layout(uint32_t width, uint32_t height,
                                                     uint32_t format, uint32_t levels,
                                                     rhi_texture_level_t *layout, size_t *bytes)
{
    size_t total = 0;
    size_t block_bytes;
    uint32_t level;
    if (!width || !height || !levels || levels > RHI_MAX_TEXTURE_LEVELS ||
        format > RHI_TEXTURE_RGBA8_UNORM) return RHI_ERROR_INVALID_ARGUMENT;
    const uint32_t rgba8 = format == RHI_TEXTURE_RGBA8_SRGB || format == RHI_TEXTURE_RGBA8_UNORM;
    block_bytes = rgba8 ? 4u : format == RHI_TEXTURE_BC1_SRGB ? 8u : 16u;
    for (level = 0; level < levels; ++level) {
        size_t blocks_wide = width;
        size_t blocks_high = height;
        if (!rgba8) {
            blocks_wide = width / 4u + (width % 4u != 0u);
            blocks_high = height / 4u + (height % 4u != 0u);
        }
        if (blocks_wide > (SIZE_MAX - total) / block_bytes / blocks_high)
            return RHI_ERROR_LIMIT;
        if (layout) {
            layout[level].width = width;
            layout[level].height = height;
            layout[level].offset = total;
        }
        total += blocks_wide * blocks_high * block_bytes;
        if (level + 1u < levels && width == 1u && height == 1u)
            return RHI_ERROR_INVALID_ARGUMENT;
        if (width > 1u) width /= 2u;
        if (height > 1u) height /= 2u;
    }
    *bytes = total;
    return RHI_OK;
}

#endif
