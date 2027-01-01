#ifndef HUE_TYPEFACE_DATA_H
#define HUE_TYPEFACE_DATA_H

#include "rhi.h"

#define HUE_TYPEFACE_MAX_GLYPHS 512u

/* Sorted by Unicode scalar, ASCII occupies the first 95 entries. */
typedef struct hue_typeface_glyph {
    uint32_t scalar;
    float left, top, width, height, advance;
    float u0, v0, u1, v1;
} hue_typeface_glyph_t;

typedef struct hue_typeface {
    uintptr_t owner;
    rhi_texture_t atlas;
    struct hue_typeface *fallback;
    uint32_t refs;
    uint32_t count;
    float ascent, line_height;
    float *kerning;
    hue_typeface_glyph_t glyphs[HUE_TYPEFACE_MAX_GLYPHS];
} hue_typeface_t;

/* Implemented once in hue_draw.c for both loaded and pre-baked atlases. */
struct Color;
struct Metrics;
int32_t hue_typeface_set_fallback(void *, void *);
int32_t hue_typeface_draw(void *, void *, const uint8_t *, uint64_t, float, float,
                         float, const struct Color *);
int32_t hue_typeface_draw_layout(void *, void *, const uint8_t *, uint64_t, float,
                                float, float, float, uint32_t, const struct Color *);
int32_t hue_typeface_draw_layout_clipped(void *, void *, const uint8_t *, uint64_t, float, float, float,
                                         float, uint32_t, const float *, const struct Color *);
int32_t hue_typeface_measure(void *, const uint8_t *, uint64_t, float, struct Metrics *);
int32_t hue_typeface_measure_layout(void *, const uint8_t *, uint64_t, float, float,
                                   struct Metrics *);
int32_t hue_typeface_dispose(void *, void *);
void hue_typeface_close(void *);

#endif
