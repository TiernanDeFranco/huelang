/* Included by hue_draw.c. Font layout is a bounded, allocation-free pass over
 * UTF-8. The same line walker serves measurement and recording. */
#ifndef HUE_TYPEFACE_DRAW_H
#define HUE_TYPEFACE_DRAW_H

#include "hue_typeface_data.h"

struct Metrics {
    float width, height;
};

enum {
    HUE_TEXT_ALIGN_LEFT = 0u,
    HUE_TEXT_ALIGN_CENTER = 1u,
    HUE_TEXT_ALIGN_RIGHT = 2u
};

typedef struct hue_text_glyph_ref {
    const hue_typeface_t *face;
    uint32_t index;
} hue_text_glyph_ref_t;

static uint32_t hue_typeface_find_exact(const hue_typeface_t *face, uint32_t scalar)
{
    uint32_t first = 95;
    uint32_t last = face->count;
    if (scalar >= 32 && scalar <= 126) return scalar - 32;
    while (first < last) {
        const uint32_t mid = first + (last - first) / 2;
        if (face->glyphs[mid].scalar < scalar) first = mid + 1;
        else last = mid;
    }
    return first < face->count && face->glyphs[first].scalar == scalar ? first : face->count;
}

static hue_text_glyph_ref_t hue_typeface_resolve(const hue_typeface_t *face, uint32_t scalar)
{
    const hue_typeface_t *current;
    if (scalar == '\t') scalar = ' ';
    for (current = face; current; current = current->fallback) {
        const uint32_t i = hue_typeface_find_exact(current, scalar);
        if (current->atlas && i < current->count &&
            (current->glyphs[i].width > 0.0f || current->glyphs[i].advance > 0.0f))
            return (hue_text_glyph_ref_t){current, i};
    }
    return (hue_text_glyph_ref_t){face, hue_typeface_find_exact(face, '?')};
}

static float hue_typeface_pair(const hue_text_glyph_ref_t previous,
                               const hue_text_glyph_ref_t current)
{
    if (!previous.face || previous.face != current.face || previous.index >= previous.face->count)
        return 0.0f;
    return previous.face->kerning[previous.index * previous.face->count + current.index];
}

static float hue_typeface_advance(const hue_text_glyph_ref_t previous,
                                  const hue_text_glyph_ref_t current)
{
    return hue_typeface_pair(previous, current) + current.face->glyphs[current.index].advance;
}

static int hue_typeface_space(uint32_t scalar)
{
    return scalar == ' ' || scalar == '\t';
}

/* Find one visual line. A returned break is either a newline or a wrapping
 * boundary. The caller advances past the boundary and optional whitespace. */
static const uint8_t *hue_typeface_line_end(
    const hue_typeface_t *face, const uint8_t *start, const uint8_t *end,
    float max_width, const uint8_t **next, float *width)
{
    const uint8_t *cursor = start;
    const uint8_t *last_space = NULL;
    const uint8_t *after_space = NULL;
    const uint8_t *fit_end = start;
    hue_text_glyph_ref_t previous = {0};
    float pen = 0.0f;
    int first = 1;
    while (cursor < end) {
        const uint8_t *before = cursor;
        const uint32_t scalar = hue_font_decode(&cursor, end);
        hue_text_glyph_ref_t glyph;
        float advance;
        if (scalar == '\r') continue;
        if (scalar == '\n') {
            *next = cursor;
            *width = pen;
            return before;
        }
        glyph = hue_typeface_resolve(face, scalar);
        advance = hue_typeface_advance(previous, glyph);
        if (max_width > 0.0f && !first && pen + advance > max_width) {
            if (last_space && last_space > start) {
                const uint8_t *trim = last_space;
                while (trim > start && (trim[-1] == ' ' || trim[-1] == '\t')) --trim;
                cursor = after_space;
                while (cursor < end && (*cursor == ' ' || *cursor == '\t')) ++cursor;
                *next = cursor;
                previous = (hue_text_glyph_ref_t){0};
                pen = 0.0f;
                cursor = start;
                while (cursor < trim) {
                    const uint32_t part = hue_font_decode(&cursor, trim);
                    const hue_text_glyph_ref_t part_glyph = hue_typeface_resolve(face, part);
                    pen += hue_typeface_advance(previous, part_glyph);
                    previous = part_glyph;
                }
                *width = pen;
                return trim;
            }
            if (fit_end > start) {
                *next = before;
                *width = pen;
                return fit_end;
            }
        }
        if (hue_typeface_space(scalar)) {
            last_space = before;
            after_space = cursor;
        }
        pen += advance;
        previous = glyph;
        fit_end = cursor;
        first = 0;
    }
    *next = end;
    *width = pen;
    return end;
}

static rhi_result_t hue_typeface_draw_line(
    hue_draw_batch_t *batch, const hue_typeface_t *face, const uint8_t *start,
    const uint8_t *line_end, float x, float y, float scale, const struct Color *color,
    const float *clip)
{
    const uint8_t *cursor = start;
    hue_text_glyph_ref_t previous = {0};
    while (cursor < line_end) {
        const uint32_t scalar = hue_font_decode(&cursor, line_end);
        hue_text_glyph_ref_t glyph;
        const hue_typeface_glyph_t *record;
        rhi_result_t status;
        if (scalar == '\r') continue;
        glyph = hue_typeface_resolve(face, scalar);
        x += hue_typeface_pair(previous, glyph) * scale;
        if (hue_typeface_space(scalar)) {
            x += glyph.face->glyphs[glyph.index].advance * scale;
            previous = glyph;
            continue;
        }
        record = &glyph.face->glyphs[glyph.index];
        if (record->width > 0.0f && record->height > 0.0f) {
            hue_font_uv_t uv = {record->u0, record->v0, record->u1, record->v1};
            float gx=x+record->left*scale, gy=y+record->top*scale;
            float gw=record->width*scale, gh=record->height*scale;
            if(clip){
                if(!isfinite(gx)||!isfinite(gy)||!isfinite(gw)||!isfinite(gh)||
                    !(gw>0)||!(gh>0)||!isfinite(gx+gw)||!isfinite(gy+gh))return RHI_ERROR_INVALID_ARGUMENT;
                float x0=fmaxf(gx,clip[0]),y0=fmaxf(gy,clip[1]);
                float x1=fminf(gx+gw,clip[0]+clip[2]),y1=fminf(gy+gh,clip[1]+clip[3]);
                if(x1<=x0||y1<=y0){x+=record->advance*scale;previous=glyph;continue;}
                float u0=uv.u0,v0=uv.v0,du=uv.u1-u0,dv=uv.v1-v0;
                uv.u0=u0+(x0-gx)/gw*du;uv.u1=u0+(x1-gx)/gw*du;
                uv.v0=v0+(y0-gy)/gh*dv;uv.v1=v0+(y1-gy)/gh*dv;
                gx=x0;gy=y0;gw=x1-x0;gh=y1-y0;
            }
            status = hue_draw_room(batch, 6, glyph.face->atlas, 0);
            if (status != RHI_OK) return status;
            status = hue_draw_quad(batch, batch->vertices + batch->vertex_count,
                                   gx, gy, gw, gh, uv, color);
            if (status != RHI_OK) return status;
            status = hue_draw_commit_2d(batch, 6, glyph.face->atlas);
            if (status != RHI_OK) return status;
        }
        x += record->advance * scale;
        previous = glyph;
    }
    return RHI_OK;
}



static rhi_result_t hue_typeface_layout(
    hue_draw_batch_t *batch, const hue_typeface_t *face, const uint8_t *bytes, uint64_t size,
    float x, float y, float scale, float max_width, uint32_t align,
    const struct Color *color, struct Metrics *metrics, const float *clip)
{
    const uint8_t *cursor;
    const uint8_t *end;
    float limit;
    float widest = 0.0f;
    float line_count = 0.0f;
    if (!face || !face->atlas || (size && !bytes) || size > SIZE_MAX ||
        !isfinite(x) || !isfinite(y) || !(scale > 0.0f) || !isfinite(scale) ||
        !(max_width >= 0.0f) || !isfinite(max_width) || align > HUE_TEXT_ALIGN_RIGHT)
        return RHI_ERROR_INVALID_ARGUMENT;
    if(clip && (!isfinite(clip[0])||!isfinite(clip[1])||!isfinite(clip[2])||!isfinite(clip[3])||
                clip[2]<0||clip[3]<0||!isfinite(clip[0]+clip[2])||!isfinite(clip[1]+clip[3])))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (batch) {
        if (batch->owner != face->owner || !hue_draw_valid_color(color))
            return RHI_ERROR_INVALID_ARGUMENT;
        if (!batch->recording) return RHI_ERROR_INVALID_STATE;
    }
    if (!size) {
        if (metrics) *metrics = (struct Metrics){0};
        return RHI_OK;
    }
    /* The batch never exposes its tail until submission. Keep the previous
     * span length too, since adjacent runs can merge with the first glyph. */
    const uint32_t old_vertices = batch ? batch->vertex_count : 0;
    const uint32_t old_spans = batch ? batch->span_count : 0;
    const uint32_t old_tail = old_spans ? batch->spans[old_spans - 1].count : 0;
    limit = max_width > 0.0f ? max_width / scale : 0.0f;
    end = bytes + (size_t)size;
    cursor = bytes;
    while (cursor < end) {
        const uint8_t *next;
        float line_width;
        const uint8_t *line_end = hue_typeface_line_end(face, cursor, end, limit, &next, &line_width);
        if (batch) {
            rhi_result_t result;
            float line_x = x;
            if (align == HUE_TEXT_ALIGN_CENTER) line_x += (max_width - line_width * scale) * 0.5f;
            else if (align == HUE_TEXT_ALIGN_RIGHT) line_x += max_width - line_width * scale;
            result = hue_typeface_draw_line(batch, face, cursor, line_end, line_x,
                y + (line_count * face->line_height + face->ascent) * scale, scale, color, clip);
            if (result != RHI_OK) {
                batch->vertex_count = old_vertices;
                batch->span_count = old_spans;
                if (old_spans) batch->spans[old_spans - 1].count = old_tail;
                return result;
            }
        }
        if (line_width > widest) widest = line_width;
        line_count += 1.0f;
        cursor = next;
        if (line_end < end && *line_end == '\n' && cursor == end)
            line_count += 1.0f;
    }
    if (metrics) {
        metrics->width = widest * scale;
        metrics->height = line_count * face->line_height * scale;
    }
    return RHI_OK;
}

int32_t hue_typeface_set_fallback(void *opaque, void *alternate)
{
    hue_typeface_t *face = opaque;
    hue_typeface_t *fallback = alternate;
    hue_typeface_t *cursor;
    if (!face || !face->atlas || (fallback && (!fallback->atlas || fallback->owner != face->owner)) ||
        fallback == face)
        return RHI_ERROR_INVALID_ARGUMENT;
    for (cursor = fallback; cursor; cursor = cursor->fallback)
        if (cursor == face) return RHI_ERROR_INVALID_ARGUMENT;
    if (face->fallback == fallback) return RHI_OK;
    if (fallback && fallback->refs == UINT32_MAX) return RHI_ERROR_LIMIT;
    if (fallback) ++fallback->refs;
    hue_typeface_close(face->fallback);
    face->fallback = fallback;
    return RHI_OK;
}

int32_t hue_typeface_draw(void *batch, void *face, const uint8_t *bytes, uint64_t size,
                          float x, float y, float scale, const struct Color *color)
{
    if (!batch) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_typeface_layout(batch, face, bytes, size, x, y, scale, 0.0f,
                               HUE_TEXT_ALIGN_LEFT, color, NULL, NULL);
}

int32_t hue_typeface_draw_layout(void *batch, void *face, const uint8_t *bytes, uint64_t size,
                                 float x, float y, float scale, float max_width,
                                 uint32_t align, const struct Color *color)
{
    if (!batch) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_typeface_layout(batch, face, bytes, size, x, y, scale, max_width,
                               align, color, NULL, NULL);
}

int32_t hue_typeface_draw_layout_clipped(void *batch, void *face, const uint8_t *bytes, uint64_t size,
                                         float x, float y, float scale, float max_width,
                                         uint32_t align, const float *clip, const struct Color *color)
{
    if (!batch || !clip) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_typeface_layout(batch, face, bytes, size, x, y, scale, max_width,
                               align, color, NULL, clip);
}

int32_t hue_typeface_measure(void *face, const uint8_t *bytes, uint64_t size,
                             float scale, struct Metrics *out)
{
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = (struct Metrics){0};
    return hue_typeface_layout(NULL, face, bytes, size, 0.0f, 0.0f, scale, 0.0f,
                               HUE_TEXT_ALIGN_LEFT, NULL, out, NULL);
}

int32_t hue_typeface_measure_layout(void *face, const uint8_t *bytes, uint64_t size,
                                    float scale, float max_width, struct Metrics *out)
{
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = (struct Metrics){0};
    return hue_typeface_layout(NULL, face, bytes, size, 0.0f, 0.0f, scale, max_width,
                               HUE_TEXT_ALIGN_LEFT, NULL, out, NULL);
}

int32_t hue_typeface_dispose(void *device, void *opaque)
{
    hue_typeface_t *face = opaque;
    rhi_result_t status;
    if (!device || !face || face->owner != (uintptr_t)device)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (!face->atlas) return RHI_OK;
    status = rhi_destroy_texture(device, face->atlas);
    if (status == RHI_OK) face->atlas = 0;
    return status;
}

void hue_typeface_close(void *opaque)
{
    hue_typeface_t *face = opaque;
    while (face && face->refs && --face->refs == 0) {
        hue_typeface_t *fallback = face->fallback;
        free(face->kerning);
        free(face);
        face = fallback;
    }
}

#endif

