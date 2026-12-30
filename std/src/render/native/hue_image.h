#ifndef HUE_IMAGE_H
#define HUE_IMAGE_H

#include "rhi.h"

typedef struct hue_image_pixels {
    uint32_t width;
    uint32_t height;
    uint8_t *rgba8;
    size_t size;
} hue_image_pixels_t;

/* Decode PNG, JPEG, and WebP through the installed Windows Imaging Component.
 * The codec remains a build/runtime dependency of the host OS. */
int32_t hue_image_decode_bytes(const uint8_t *bytes, uint64_t size,
                               hue_image_pixels_t *out);
int32_t hue_image_decode_file(const char *path, hue_image_pixels_t *out);
void hue_image_free(hue_image_pixels_t *image);

int32_t hue_image_load_texture(void *device, const uint8_t *bytes, uint64_t size,
                               rhi_texture_t *out, uint32_t *width, uint32_t *height);
int32_t hue_image_load_texture_file(void *device, const char *path,
                                    rhi_texture_t *out, uint32_t *width, uint32_t *height);

#endif
