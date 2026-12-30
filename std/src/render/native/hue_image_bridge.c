#include "hue_image.c"

typedef struct hue_image_info {
    uint32_t width;
    uint32_t height;
} hue_image_info_t;

uint32_t hue_image_load(void *device, const char *path, void *info, int32_t *status)
{
    hue_image_info_t *out = (hue_image_info_t *)info;
    rhi_texture_t texture = 0;
    if (!out || !status) return 0;
    *status = hue_image_load_texture_file(device, path, &texture, &out->width, &out->height);
    return *status == RHI_OK ? texture : 0;
}

uint32_t hue_image_load_bytes(void *device, const uint8_t *bytes, uint64_t size,
                              void *info, int32_t *status)
{
    hue_image_info_t *out = (hue_image_info_t *)info;
    rhi_texture_t texture = 0;
    if (!out || !status) return 0;
    *status = hue_image_load_texture(device, bytes, size, &texture, &out->width, &out->height);
    return *status == RHI_OK ? texture : 0;
}
