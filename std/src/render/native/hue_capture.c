#include "rhi.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

static void hue_capture_u16(uint8_t *dst, uint16_t value)
{
    dst[0] = (uint8_t)value;
    dst[1] = (uint8_t)(value >> 8);
}

static void hue_capture_u32(uint8_t *dst, uint32_t value)
{
    dst[0] = (uint8_t)value;
    dst[1] = (uint8_t)(value >> 8);
    dst[2] = (uint8_t)(value >> 16);
    dst[3] = (uint8_t)(value >> 24);
}

static void hue_capture_s32(uint8_t *dst, int32_t value)
{
    hue_capture_u32(dst, (uint32_t)value);
}

int32_t hue_render_capture_save_bmp(void *device, uint32_t target,
                                    uint32_t width, uint32_t height, const char *path)
{
    uint8_t *rgba = NULL;
    uint8_t *row = NULL;
    FILE *file = NULL;
    uint64_t pixels;
    uint64_t source_bytes;
    uint64_t row_bytes;
    uint64_t image_bytes;
    uint64_t file_bytes;
    uint32_t y;
    rhi_target_readback_desc_t readback;
    rhi_result_t result;

    if (!device || !target || !width || !height || !path || !*path)
        return RHI_ERROR_INVALID_ARGUMENT;
    /* This exporter consumes RGBA8 rows. Do not treat one-byte R8 rows as
     * four-channel pixels or open/overwrite the destination on that request. */
    if (rhi_target_capabilities(device) & RHI_TARGET_CAP_R8_COLOR_ONLY) {
        if (rhi_target_color_format(device, target) == RHI_TARGET_FORMAT_R8_UNORM)
            return RHI_ERROR_UNSUPPORTED;
    }
    if (width > UINT32_MAX / 4u)
        return RHI_ERROR_LIMIT;
    pixels = (uint64_t)width * (uint64_t)height;
    source_bytes = pixels * 4u;
    if (source_bytes > RHI_TARGET_MAX_READBACK_BYTES)
        return RHI_ERROR_LIMIT;
    row_bytes = ((uint64_t)width * 3u + 3u) & ~3ull;
    image_bytes = row_bytes * (uint64_t)height;
    file_bytes = 54u + image_bytes;
    if (row_bytes > UINT32_MAX || image_bytes > UINT32_MAX ||
        file_bytes > UINT32_MAX || source_bytes > SIZE_MAX)
        return RHI_ERROR_LIMIT;

    /* A caller can supply a larger pitch or height than the actual target. */
    rgba = calloc(1u, (size_t)source_bytes);
    row = malloc((size_t)row_bytes);
    if (!rgba || !row) {
        free(rgba);
        free(row);
        return RHI_ERROR_OUT_OF_MEMORY;
    }
    readback.pixels = rgba;
    readback.size = (size_t)source_bytes;
    readback.row_pitch = width * 4u;
    result = rhi_target_readback((rhi_t *)device, target, &readback);
    if (result != RHI_OK) {
        free(rgba);
        free(row);
        return result;
    }

    file = fopen(path, "wb");
    if (!file) {
        free(rgba);
        free(row);
        return RHI_ERROR_BACKEND;
    }
    {
        uint8_t header[54] = {0};
        header[0] = 'B';
        header[1] = 'M';
        hue_capture_u32(header + 2, (uint32_t)file_bytes);
        hue_capture_u32(header + 10, 54u);
        hue_capture_u32(header + 14, 40u);
        hue_capture_s32(header + 18, (int32_t)width);
        /* Negative height keeps the target's top row at the top of the BMP. */
        hue_capture_s32(header + 22, -(int32_t)height);
        hue_capture_u16(header + 26, 1u);
        hue_capture_u16(header + 28, 24u);
        hue_capture_u32(header + 34, (uint32_t)image_bytes);
        hue_capture_s32(header + 38, 2835);
        hue_capture_s32(header + 42, 2835);
        if (fwrite(header, 1, sizeof header, file) != sizeof header) {
            fclose(file);
            free(rgba);
            free(row);
            return RHI_ERROR_BACKEND;
        }
    }
    for (y = 0; y < height; ++y) {
        uint32_t x;
        memset(row, 0, (size_t)row_bytes);
        for (x = 0; x < width; ++x) {
            const uint8_t *src = rgba + ((size_t)y * width + x) * 4u;
            uint8_t *dst = row + (size_t)x * 3u;
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
        }
        if (fwrite(row, 1, (size_t)row_bytes, file) != (size_t)row_bytes) {
            fclose(file);
            free(rgba);
            free(row);
            return RHI_ERROR_BACKEND;
        }
    }
    if (fclose(file) != 0) {
        free(rgba);
        free(row);
        return RHI_ERROR_BACKEND;
    }
    free(rgba);
    free(row);
    return RHI_OK;
}

