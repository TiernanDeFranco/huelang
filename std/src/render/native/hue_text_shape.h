#ifndef HUE_TEXT_SHAPE_H
#define HUE_TEXT_SHAPE_H

#include "rhi.h"

#define HUE_TEXT_SHAPE_MAX_BYTES (256u * 1024u)

typedef struct hue_text_shape {
    uintptr_t owner;
    rhi_texture_t texture;
    uint32_t width;
    uint32_t height;
    float advance;
    uint32_t refs;
} hue_text_shape_t;

#endif

