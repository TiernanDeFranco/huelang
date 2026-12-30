#include "hue_baked_font_format.h"
#include "hue_typeface_data.h"

#include <float.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#ifdef HUE_BAKED_FONT_TOOL
#include "hue_font_decode.h"
#include "hue_dwrite.h"
#endif

#ifndef HUE_BAKED_FONT_TOOL

static uint32_t hue_baked_read_u32(const uint8_t *bytes)
{
    return (uint32_t)bytes[0] | ((uint32_t)bytes[1] << 8) |
           ((uint32_t)bytes[2] << 16) | ((uint32_t)bytes[3] << 24);
}

static float hue_baked_read_f32(const uint8_t *bytes)
{
    const uint32_t bits = hue_baked_read_u32(bytes);
    float value;
    memcpy(&value, &bits, sizeof value);
    return value;
}

static int hue_baked_valid_float(float value)
{
    return isfinite(value) && fabsf(value) <= FLT_MAX;
}

static int hue_baked_range(uint64_t offset, uint64_t length, uint64_t size)
{
    return offset <= size && length <= size - offset;
}

void *hue_baked_font_load(void *device, const uint8_t *bytes, uint64_t size, int32_t *status)
{
    hue_typeface_t *face;
    rhi_texture_desc_t texture;
    uint32_t width, height, count, glyph_bytes, kerning_count, kerning_bytes, pixels_bytes;
    uint32_t total, i;
    uint64_t offset, expected_kerning, expected_pixels;
    const uint8_t *cursor;
    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if (!device || !bytes || size < HUE_BAKED_FONT_HEADER_BYTES) return NULL;
    if (bytes[0] != HUE_BAKED_FONT_MAGIC_0 || bytes[1] != HUE_BAKED_FONT_MAGIC_1 ||
        bytes[2] != HUE_BAKED_FONT_MAGIC_2 || bytes[3] != HUE_BAKED_FONT_MAGIC_3 ||
        hue_baked_read_u32(bytes + 4) != HUE_BAKED_FONT_VERSION ||
        hue_baked_read_u32(bytes + 8) != HUE_BAKED_FONT_HEADER_BYTES) {
        return NULL;
    }
    width = hue_baked_read_u32(bytes + 12);
    height = hue_baked_read_u32(bytes + 16);
    count = hue_baked_read_u32(bytes + 20);
    glyph_bytes = hue_baked_read_u32(bytes + 24);
    kerning_count = hue_baked_read_u32(bytes + 28);
    kerning_bytes = hue_baked_read_u32(bytes + 32);
    pixels_bytes = hue_baked_read_u32(bytes + 36);
    total = hue_baked_read_u32(bytes + 48);
    expected_kerning = (uint64_t)count * count * sizeof(float);
    expected_pixels = (uint64_t)width * height * 4u;
    if (!width || !height || width > HUE_BAKED_FONT_MAX_ATLAS ||
        height > HUE_BAKED_FONT_MAX_ATLAS || count < 95u ||
        count > HUE_BAKED_FONT_MAX_GLYPHS || glyph_bytes != HUE_BAKED_FONT_GLYPH_BYTES ||
        kerning_count != (uint32_t)((uint64_t)count * count) ||
        kerning_bytes != expected_kerning || pixels_bytes != expected_pixels ||
        total < HUE_BAKED_FONT_HEADER_BYTES || total > size ||
        (uint64_t)HUE_BAKED_FONT_HEADER_BYTES + (uint64_t)count * glyph_bytes +
            kerning_bytes + pixels_bytes != total) {
        *status = RHI_ERROR_INVALID_ARGUMENT;
        return NULL;
    }
    offset = HUE_BAKED_FONT_HEADER_BYTES;
    if (!hue_baked_range(offset, (uint64_t)count * glyph_bytes + kerning_bytes + pixels_bytes, size)) {
        *status = RHI_ERROR_LIMIT;
        return NULL;
    }
    face = calloc(1, sizeof *face);
    if (!face) {
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    face->owner = (uintptr_t)device;
    face->refs = 1u;
    face->count = count;
    face->ascent = hue_baked_read_f32(bytes + 40);
    face->line_height = hue_baked_read_f32(bytes + 44);
    if (!hue_baked_valid_float(face->ascent) || !hue_baked_valid_float(face->line_height) ||
        face->line_height <= 0.0f) {
        free(face);
        *status = RHI_ERROR_INVALID_ARGUMENT;
        return NULL;
    }
    cursor = bytes + offset;
    for (i = 0; i < count; ++i, cursor += HUE_BAKED_FONT_GLYPH_BYTES) {
        hue_typeface_glyph_t *glyph = &face->glyphs[i];
        glyph->scalar = hue_baked_read_u32(cursor);
        glyph->left = hue_baked_read_f32(cursor + 4);
        glyph->top = hue_baked_read_f32(cursor + 8);
        glyph->width = hue_baked_read_f32(cursor + 12);
        glyph->height = hue_baked_read_f32(cursor + 16);
        glyph->advance = hue_baked_read_f32(cursor + 20);
        glyph->u0 = hue_baked_read_f32(cursor + 24);
        glyph->v0 = hue_baked_read_f32(cursor + 28);
        glyph->u1 = hue_baked_read_f32(cursor + 32);
        glyph->v1 = hue_baked_read_f32(cursor + 36);
        if (glyph->scalar > 0x10ffffu ||
            (glyph->scalar >= 0xd800u && glyph->scalar <= 0xdfffu) ||
            (i < 95u && glyph->scalar != i + 32u) ||
            (i > 0u && glyph->scalar <= face->glyphs[i - 1u].scalar) ||
            !hue_baked_valid_float(glyph->left) || !hue_baked_valid_float(glyph->top) ||
            !hue_baked_valid_float(glyph->width) || !hue_baked_valid_float(glyph->height) ||
            !hue_baked_valid_float(glyph->advance) || glyph->width < 0.0f ||
            glyph->height < 0.0f || glyph->advance < 0.0f ||
            !isfinite(glyph->u0) || !isfinite(glyph->v0) || !isfinite(glyph->u1) || !isfinite(glyph->v1) ||
            glyph->u0 < 0.0f || glyph->v0 < 0.0f || glyph->u1 > 1.0f || glyph->v1 > 1.0f ||
            glyph->u1 < glyph->u0 || glyph->v1 < glyph->v0) {
            free(face);
            *status = RHI_ERROR_INVALID_ARGUMENT;
            return NULL;
        }
    }
    face->kerning = malloc((size_t)kerning_bytes);
    if (!face->kerning) {
        free(face);
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    cursor = bytes + offset + (uint64_t)count * glyph_bytes;
    for (i = 0; i < kerning_count; ++i) face->kerning[i] = hue_baked_read_f32(cursor + i * 4u);
    cursor += kerning_bytes;
    for (i = 0; i < kerning_count; ++i) {
        if (!hue_baked_valid_float(face->kerning[i])) {
            free(face->kerning);
            free(face);
            *status = RHI_ERROR_INVALID_ARGUMENT;
            return NULL;
        }
    }
    texture.width = width;
    texture.height = height;
    texture.rgba8 = cursor;
    *status = rhi_create_texture(device, &texture, &face->atlas);
    if (*status != RHI_OK) {
        free(face->kerning);
        free(face);
        return NULL;
    }
    return face;
}

int32_t hue_baked_font_draw(void *batch, void *face, const uint8_t *bytes, uint64_t size,
                            float x, float y, float scale, const struct Color *color)
{
    return hue_typeface_draw(batch, face, bytes, size, x, y, scale, color);
}

int32_t hue_baked_font_draw_layout(void *batch, void *face, const uint8_t *bytes, uint64_t size,
                                   float x, float y, float scale, float max_width,
                                   uint32_t align, const struct Color *color)
{
    return hue_typeface_draw_layout(batch, face, bytes, size, x, y, scale, max_width, align, color);
}

int32_t hue_baked_font_measure(void *face, const uint8_t *bytes, uint64_t size,
                               float scale, struct Metrics *out)
{
    return hue_typeface_measure(face, bytes, size, scale, out);
}

int32_t hue_baked_font_measure_layout(void *face, const uint8_t *bytes, uint64_t size,
                                      float scale, float max_width, struct Metrics *out)
{
    return hue_typeface_measure_layout(face, bytes, size, scale, max_width, out);
}

int32_t hue_baked_font_set_fallback(void *face, void *fallback)
{
    return hue_typeface_set_fallback(face, fallback);
}

int32_t hue_baked_font_dispose(void *device, void *face)
{
    return hue_typeface_dispose(device, face);
}

void hue_baked_font_close(void *face)
{
    hue_typeface_close(face);
}

#else

typedef struct hue_bake_result {
    uint32_t width, height, count;
    float ascent, line_height;
    hue_typeface_glyph_t glyphs[HUE_BAKED_FONT_MAX_GLYPHS];
    float *kerning;
    uint8_t *rgba;
} hue_bake_result_t;

static rhi_result_t hue_baked_characters(hue_typeface_glyph_t *glyphs, uint32_t *count,
                                         const uint8_t *extra, uint64_t size)
{
    const uint8_t *end;
    uint32_t i;
    for (i = 0; i < 95u; ++i) glyphs[i].scalar = i + 32u;
    *count = 95u;
    if (!size) return RHI_OK;
    if (!extra || size > SIZE_MAX) return RHI_ERROR_INVALID_ARGUMENT;
    end = extra + (size_t)size;
    while (extra < end) {
        const uint32_t scalar = hue_font_decode(&extra, end);
        uint32_t first = 95u;
        uint32_t last = *count;
        if (scalar < 0xa0u) continue;
        while (first < last) {
            const uint32_t mid = first + (last - first) / 2u;
            if (glyphs[mid].scalar < scalar) first = mid + 1u;
            else last = mid;
        }
        if (first < *count && glyphs[first].scalar == scalar) continue;
        if (*count == HUE_BAKED_FONT_MAX_GLYPHS) return RHI_ERROR_LIMIT;
        memmove(&glyphs[first + 1u], &glyphs[first], (*count - first) * sizeof(glyphs[0]));
        glyphs[first].scalar = scalar;
        ++*count;
    }
    return RHI_OK;
}

typedef struct hue_baked_atlas {
    uint32_t x, y, row_height, width, height;
    uint8_t *rgba;
} hue_baked_atlas_t;

static rhi_result_t hue_baked_add(hue_baked_atlas_t *atlas, hue_typeface_glyph_t *out,
                                  const hue_raster_glyph_t *glyph)
{
    uint32_t row, bottom;
    out->advance = glyph->advance;
    if (!glyph->width || !glyph->height) return RHI_OK;
    if (glyph->width + 2u > atlas->width) return RHI_ERROR_LIMIT;
    if (atlas->x + glyph->width + 1u > atlas->width) {
        atlas->y += atlas->row_height + 2u;
        atlas->x = 1u;
        atlas->row_height = 0u;
    }
    bottom = atlas->y + glyph->height + 1u;
    if (bottom > HUE_BAKED_FONT_MAX_ATLAS) return RHI_ERROR_LIMIT;
    if (bottom > atlas->height) {
        const size_t stride = (size_t)atlas->width * 4u;
        uint32_t height = atlas->height ? atlas->height : 64u;
        uint8_t *rgba;
        while (height < bottom) height *= 2u;
        rgba = realloc(atlas->rgba, stride * height);
        if (!rgba) return RHI_ERROR_OUT_OF_MEMORY;
        memset(rgba + stride * atlas->height, 0, stride * (height - atlas->height));
        atlas->height = height;
        atlas->rgba = rgba;
    }
    for (row = 0; row < glyph->height; ++row) {
        uint32_t col;
        uint8_t *dst = atlas->rgba + ((atlas->y + row) * atlas->width + atlas->x) * 4u;
        for (col = 0; col < glyph->width; ++col) {
            dst[0] = dst[1] = dst[2] = 255u;
            dst[3] = glyph->coverage[row * glyph->width + col];
            dst += 4;
        }
    }
    out->left = (float)glyph->left;
    out->top = (float)glyph->top;
    out->width = (float)glyph->width;
    out->height = (float)glyph->height;
    out->u0 = (float)atlas->x;
    out->v0 = (float)atlas->y;
    atlas->x += glyph->width + 2u;
    if (atlas->row_height < glyph->height) atlas->row_height = glyph->height;
    return RHI_OK;
}

rhi_result_t hue_baked_font_build(const uint8_t *bytes, uint64_t size, float pixels,
                                  const uint8_t *extra, uint64_t extra_size,
                                  hue_bake_result_t *out)
{
    hue_raster_face_t raster = {0};
    hue_baked_atlas_t atlas = {0};
    uint16_t indices[HUE_BAKED_FONT_MAX_GLYPHS];
    uint32_t i;
    rhi_result_t status;
    if (!out || !bytes || !size || !isfinite(pixels) || pixels < 1.0f || pixels > 128.0f ||
        (extra_size && !extra)) return RHI_ERROR_INVALID_ARGUMENT;
    memset(out, 0, sizeof *out);
    status = hue_baked_characters(out->glyphs, &out->count, extra, extra_size);
    if (status != RHI_OK) return status;
    status = hue_raster_open(&raster, bytes, size, pixels);
    if (status != RHI_OK) return status;
    atlas.width = pixels <= 32.0f ? 512u : pixels <= 64.0f ? 1024u : 2048u;
    atlas.x = atlas.y = 1u;
    out->ascent = raster.ascent;
    out->line_height = raster.line_height;
    for (i = 0; i < out->count; ++i) {
        hue_raster_glyph_t glyph;
        status = hue_raster_glyph(&raster, out->glyphs[i].scalar, &glyph);
        if (status != RHI_OK) break;
        indices[i] = glyph.index;
        status = hue_baked_add(&atlas, &out->glyphs[i], &glyph);
        if (status != RHI_OK) break;
    }
    if (status == RHI_OK && !atlas.rgba) status = RHI_ERROR_UNSUPPORTED;
    if (status == RHI_OK) {
        out->width = atlas.width;
        out->height = atlas.y + atlas.row_height + 1u;
        for (i = 0; i < out->count; ++i) {
            hue_typeface_glyph_t *glyph = &out->glyphs[i];
            glyph->u1 = (glyph->u0 + glyph->width) / (float)out->width;
            glyph->v1 = (glyph->v0 + glyph->height) / (float)out->height;
            glyph->u0 /= (float)out->width;
            glyph->v0 /= (float)out->height;
        }
        if (!indices['?' - 32u]) out->glyphs['?' - 32u].advance = pixels * 0.5f;
        for (i = 0; i < out->count; ++i) {
            if (!indices[i] && i != '?' - 32u) {
                indices[i] = indices['?' - 32u];
                out->glyphs[i] = (hue_typeface_glyph_t){ .scalar = out->glyphs[i].scalar };
            }
        }
        out->kerning = calloc((size_t)out->count * out->count, sizeof(float));
        if (!out->kerning) status = RHI_ERROR_OUT_OF_MEMORY;
        else status = hue_raster_kerning(&raster, indices, out->count, out->kerning);
    }
    hue_raster_close(&raster);
    if (status != RHI_OK) {
        free(atlas.rgba);
        free(out->kerning);
        memset(out, 0, sizeof *out);
        return status;
    }
    out->rgba = atlas.rgba;
    return RHI_OK;
}

void hue_baked_font_free_result(hue_bake_result_t *result)
{
    if (result) {
        free(result->kerning);
        free(result->rgba);
        memset(result, 0, sizeof *result);
    }
}

#endif
