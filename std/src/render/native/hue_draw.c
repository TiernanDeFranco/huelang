/* Fixed CPU batch for the standard HueSL canvas pipeline. */
#include "rhi.h"
#include "hue_font.h"
#include "metal_artifact_wire.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

enum {
    HUE_DRAW_MAX_VERTICES = 16384,
    HUE_DRAW_MAX_SPANS = 128,
    HUE_DRAW_MAX_TESSELLATION = 128
};

/* Same layout as std::render::batch::Color and std::render::AutoBind. */
struct Color {
    float red, green, blue, alpha;
};
struct AutoBind {
    uint32_t push_offset;
    uint8_t slot, resource_type;
};

/* Five packed float pairs, matching CanvasVertex in canvas.huesl. */
typedef struct hue_draw_vertex {
    float clip[4];
    float uv[2];
    float color[4];
} hue_draw_vertex_t;
typedef char hue_draw_vertex_layout[(sizeof(hue_draw_vertex_t) == 40 &&
                                     offsetof(hue_draw_vertex_t, uv) == 16 &&
                                     offsetof(hue_draw_vertex_t, color) == 24) ? 1 : -1];

/* A solid primitive can share a draw with glyphs and skip the texture lookup. */
static const hue_font_uv_t hue_draw_solid = {-1.0f, 0.0f, -1.0f, 0.0f};

typedef struct hue_draw_span {
    uint32_t first;
    uint32_t count;
    rhi_texture_t texture;
    uint32_t depth;
} hue_draw_span_t;

typedef struct hue_draw_batch {
    uintptr_t owner;
    rhi_pipeline_t overlay;
    rhi_pipeline_t geometry;
    rhi_texture_t atlas;
    rhi_sampler_t nearest;
    float clip_scale_x;
    float clip_scale_y;
    float clip_bounds[4]; /* Left, top, right and bottom in canvas clip space. */
    uint32_t clipping;
    uint32_t draw_bytes;
    uint32_t first_mask;
    uint32_t recording;
    uint32_t vertex_count;
    uint32_t span_count;
    hue_draw_span_t spans[HUE_DRAW_MAX_SPANS];
    hue_draw_vertex_t vertices[HUE_DRAW_MAX_VERTICES];
} hue_draw_batch_t;

static rhi_result_t hue_draw_release_resources(rhi_t *device, hue_draw_batch_t *batch)
{
    rhi_result_t first_error = RHI_OK;
    rhi_result_t result;
    if (batch->overlay) {
        result = rhi_destroy_pipeline(device, batch->overlay);
        if (result == RHI_OK) batch->overlay = 0;
        else if (first_error == RHI_OK) first_error = result;
    }
    if (batch->geometry) {
        result = rhi_destroy_pipeline(device, batch->geometry);
        if (result == RHI_OK) batch->geometry = 0;
        else if (first_error == RHI_OK) first_error = result;
    }
    if (batch->atlas) {
        result = rhi_destroy_texture(device, batch->atlas);
        if (result == RHI_OK) batch->atlas = 0;
        else if (first_error == RHI_OK) first_error = result;
    }
    if (batch->nearest) {
        result = rhi_destroy_sampler(device, batch->nearest);
        if (result == RHI_OK) batch->nearest = 0;
        else if (first_error == RHI_OK) first_error = result;
    }
    return first_error;
}

static void *hue_draw_open_common(void *device,
                    const uint32_t *vertex, uint64_t vertex_words,
                    const uint32_t *fragment, uint64_t fragment_words,
                    const uint32_t *fallback_vertex, uint64_t fallback_vertex_words,
                    const uint32_t *fallback_fragment, uint64_t fallback_fragment_words,
                    const struct AutoBind *bindings, uint64_t binding_count,
                    int32_t *status, int native, uint32_t format)
{
    rhi_pipeline_desc_t pipeline = {0};
    rhi_metal_shader_t metal_vertex, metal_fragment;
    const int metal = !native && fallback_vertex && fallback_vertex_words &&
                      fallback_vertex[0] == HUE_METAL_DIRECT_MAGIC;
    const rhi_sampler_desc_t sampler = {RHI_FILTER_NEAREST, RHI_ADDRESS_CLAMP};
    uint8_t pixels[HUE_FONT_ATLAS_WIDTH * HUE_FONT_ATLAS_HEIGHT * 4];
    const rhi_texture_desc_t texture = {HUE_FONT_ATLAS_WIDTH, HUE_FONT_ATLAS_HEIGHT, pixels};
    rhi_auto_bind_t reflection[3];
    hue_draw_batch_t *batch;
    uint32_t i;

    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if ((format != UINT32_MAX && format != RHI_TARGET_FORMAT_RGBA8_UNORM &&
         format != RHI_TARGET_FORMAT_RGBA8_SRGB) ||
        !device || !bindings || binding_count != 3 ||
        !fallback_vertex || !fallback_fragment || !fallback_vertex_words || !fallback_fragment_words ||
        (!metal && (!vertex || !fragment || !vertex_words || !fragment_words)) ||
        (metal && ((vertex_words == 0) != (fragment_words == 0) ||
                   (vertex_words && (!vertex || !fragment)))) ||
        vertex_words > SIZE_MAX / sizeof(*vertex) ||
        fragment_words > SIZE_MAX / sizeof(*fragment) ||
        fallback_vertex_words > SIZE_MAX / sizeof(*fallback_vertex) ||
        fallback_fragment_words > SIZE_MAX / sizeof(*fallback_fragment))
        return NULL;
    for (i = 0; i < 3; ++i) {
        if (bindings[i].push_offset != i * sizeof(uint32_t) || bindings[i].resource_type != i)
            return NULL;
        reflection[i] = (rhi_auto_bind_t){
            bindings[i].push_offset, bindings[i].slot, bindings[i].resource_type
        };
    }

    batch = calloc(1, sizeof(*batch));
    if (!batch) {
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    batch->owner = (uintptr_t)device;
    if (native) {
        pipeline.vertex.backend_data = vertex;
        pipeline.vertex.backend_data_size = (size_t)vertex_words * sizeof(*vertex);
        pipeline.fragment.backend_data = fragment;
        pipeline.fragment.backend_data_size = (size_t)fragment_words * sizeof(*fragment);
    } else if (metal) {
        /* Ordinary Metal shader modules carry checked offline native stage
           packets, not SPIR-V. Same canonical validator as hue_bridge.c. */
        if (!hue_metal_parse_stage(fallback_vertex, (size_t)fallback_vertex_words, HUE_METAL_DIRECT_MAGIC, &metal_vertex) ||
            !hue_metal_parse_stage(fallback_fragment, (size_t)fallback_fragment_words, HUE_METAL_DIRECT_MAGIC, &metal_fragment) ||
            !hue_metal_attach_native(&metal_vertex, vertex, (size_t)vertex_words) ||
            !hue_metal_attach_native(&metal_fragment, fragment, (size_t)fragment_words) ||
            metal_vertex.draw_size != 3 * sizeof(uint32_t) || metal_fragment.draw_size != 3 * sizeof(uint32_t)) {
            free(batch);
            *status = RHI_ERROR_INVALID_ARGUMENT;
            return NULL;
        }
        pipeline.vertex.backend_data = &metal_vertex;
        pipeline.vertex.backend_data_size = sizeof metal_vertex;
        pipeline.fragment.backend_data = &metal_fragment;
        pipeline.fragment.backend_data_size = sizeof metal_fragment;
    } else {
        pipeline.vertex.bindless_spirv = vertex;
        pipeline.vertex.bindless_size = (size_t)vertex_words * sizeof(*vertex);
        pipeline.vertex.fallback_spirv = fallback_vertex;
        pipeline.vertex.fallback_size = (size_t)fallback_vertex_words * sizeof(*fallback_vertex);
        pipeline.fragment.bindless_spirv = fragment;
        pipeline.fragment.bindless_size = (size_t)fragment_words * sizeof(*fragment);
        pipeline.fragment.fallback_spirv = fallback_fragment;
        pipeline.fragment.fallback_size = (size_t)fallback_fragment_words * sizeof(*fallback_fragment);
    }
    pipeline.auto_bind = reflection;
    pipeline.auto_bind_count = 3;
    /* DXIL receives a draw-relative SV_VertexID, so supply first vertex
       explicitly. SPIR-V and Metal use the native draw's first vertex. */
    pipeline.push_size = (native ? 4 : 3) * sizeof(uint32_t);
    batch->draw_bytes = pipeline.push_size;
    batch->first_mask = native ? 0 : UINT32_MAX;
    pipeline.alpha_blend = 1;
    const rhi_raster_state_t overlay = {RHI_DEPTH_OFF, 0, RHI_BLEND_STRAIGHT, RHI_CULL_NONE, RHI_FRONT_CCW};
    const rhi_raster_state_t geometry = {RHI_DEPTH_LESS, 1, RHI_BLEND_OPAQUE, RHI_CULL_NONE, RHI_FRONT_CCW};
    *status = format == UINT32_MAX
        ? rhi_create_pipeline(device, &pipeline, &batch->overlay)
        : rhi_create_target_raster_pipeline(device, &pipeline, &overlay, format, &batch->overlay);
    if (*status == RHI_OK) {
        pipeline.alpha_blend = 0;
        pipeline.depth_test = 1;
        *status = format == UINT32_MAX
            ? rhi_create_pipeline(device, &pipeline, &batch->geometry)
            : rhi_create_target_raster_pipeline(device, &pipeline, &geometry, format, &batch->geometry);
    }
    if (*status == RHI_OK) *status = rhi_create_sampler(device, &sampler, &batch->nearest);
    if (*status == RHI_OK) {
        hue_font_fill_atlas(pixels);
        *status = rhi_create_texture(device, &texture, &batch->atlas);
    }
    if (*status == RHI_OK) return batch;
    hue_draw_release_resources(device, batch);
    free(batch);
    return NULL;
}

void *hue_draw_open(void *device,
                    const uint32_t *vertex, uint64_t vertex_words,
                    const uint32_t *fragment, uint64_t fragment_words,
                    const uint32_t *fallback_vertex, uint64_t fallback_vertex_words,
                    const uint32_t *fallback_fragment, uint64_t fallback_fragment_words,
                    const struct AutoBind *bindings, uint64_t binding_count,
                    int32_t *status)
{
    return hue_draw_open_common(device, vertex, vertex_words, fragment, fragment_words,
                                fallback_vertex, fallback_vertex_words,
                                fallback_fragment, fallback_fragment_words,
                                bindings, binding_count, status, 0, UINT32_MAX);
}

void *hue_draw_open_native(void *device, const uint32_t *vertex, uint64_t vertex_words,
                           const uint32_t *fragment, uint64_t fragment_words,
                           const struct AutoBind *bindings, uint64_t binding_count,
                           int32_t *status)
{
    return hue_draw_open_common(device, vertex, vertex_words, fragment, fragment_words,
                                vertex, vertex_words, fragment, fragment_words,
                                bindings, binding_count, status, 1, UINT32_MAX);
}

void *hue_draw_open_target(void *device,
                    const uint32_t *vertex, uint64_t vertex_words,
                    const uint32_t *fragment, uint64_t fragment_words,
                    const uint32_t *fallback_vertex, uint64_t fallback_vertex_words,
                    const uint32_t *fallback_fragment, uint64_t fallback_fragment_words,
                    const struct AutoBind *bindings, uint64_t binding_count,
                    uint32_t format, int32_t *status)
{
    if (format == UINT32_MAX) { if (status) *status = RHI_ERROR_INVALID_ARGUMENT; return NULL; }
    return hue_draw_open_common(device, vertex, vertex_words, fragment, fragment_words,
                                fallback_vertex, fallback_vertex_words,
                                fallback_fragment, fallback_fragment_words,
                                bindings, binding_count, status, 0, format);
}

void *hue_draw_open_native_target(void *device, const uint32_t *vertex, uint64_t vertex_words,
                           const uint32_t *fragment, uint64_t fragment_words,
                           const struct AutoBind *bindings, uint64_t binding_count,
                           uint32_t format, int32_t *status)
{
    if (format == UINT32_MAX) { if (status) *status = RHI_ERROR_INVALID_ARGUMENT; return NULL; }
    return hue_draw_open_common(device, vertex, vertex_words, fragment, fragment_words,
                                vertex, vertex_words, fragment, fragment_words,
                                bindings, binding_count, status, 1, format);
}

int32_t hue_draw_dispose(void *device, void *opaque)
{
    hue_draw_batch_t *batch = opaque;
    if (!device || !batch || batch->owner != (uintptr_t)device)
        return RHI_ERROR_INVALID_ARGUMENT;
    batch->recording = 0;
    return hue_draw_release_resources(device, batch);
}

void hue_draw_close(void *opaque)
{
    free(opaque);
}

int32_t hue_draw_begin(void *opaque, uint32_t width, uint32_t height)
{
    hue_draw_batch_t *batch = opaque;
    if (!batch || !width || !height) return RHI_ERROR_INVALID_ARGUMENT;
    if (batch->recording || !batch->overlay || !batch->geometry || !batch->atlas || !batch->nearest)
        return RHI_ERROR_INVALID_STATE;
    batch->clip_scale_x = 2.0f / (float)width;
    batch->clip_scale_y = 2.0f / (float)height;
    batch->clipping = 0;
    batch->vertex_count = 0;
    batch->span_count = 0;
    batch->recording = 1;
    return RHI_OK;
}

int32_t hue_draw_clip_rect(void *opaque, float x, float y, float width, float height)
{
    hue_draw_batch_t *batch = opaque;
    if (!batch || !(width >= 0.0f) || !(height >= 0.0f))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (!batch->recording) return RHI_ERROR_INVALID_STATE;
    const float bounds[4] = {
        x * batch->clip_scale_x - 1.0f, y * batch->clip_scale_y - 1.0f,
        (x + width) * batch->clip_scale_x - 1.0f,
        (y + height) * batch->clip_scale_y - 1.0f
    };
    for (unsigned i = 0; i < 4; ++i)
        if (!isfinite(bounds[i])) return RHI_ERROR_INVALID_ARGUMENT;
    memcpy(batch->clip_bounds, bounds, sizeof bounds);
    batch->clipping = 1;
    return RHI_OK;
}

int32_t hue_draw_clear_clip(void *opaque)
{
    hue_draw_batch_t *batch = opaque;
    if (!batch) return RHI_ERROR_INVALID_ARGUMENT;
    if (!batch->recording) return RHI_ERROR_INVALID_STATE;
    batch->clipping = 0;
    return RHI_OK;
}

static int hue_draw_valid_color(const struct Color *color)
{
    return color && color->red >= 0.0f && color->red <= 1.0f &&
           color->green >= 0.0f && color->green <= 1.0f &&
           color->blue >= 0.0f && color->blue <= 1.0f &&
           color->alpha >= 0.0f && color->alpha <= 1.0f;
}

static int hue_draw_new_span(const hue_draw_batch_t *batch, rhi_texture_t texture, uint32_t depth)
{
    const hue_draw_span_t *last;
    if (!batch->span_count) return 1;
    last = &batch->spans[batch->span_count - 1];
    return last->texture != texture || last->depth != depth;
}

static rhi_result_t hue_draw_room(const hue_draw_batch_t *batch, uint32_t count,
                                  rhi_texture_t texture, uint32_t depth)
{
    if (!batch || !batch->recording) return RHI_ERROR_INVALID_STATE;
    if (!texture) return RHI_ERROR_INVALID_HANDLE;
    if (count > HUE_DRAW_MAX_VERTICES - batch->vertex_count ||
        (batch->span_count == HUE_DRAW_MAX_SPANS && hue_draw_new_span(batch, texture, depth)))
        return RHI_ERROR_LIMIT;
    return RHI_OK;
}

static void hue_draw_commit(hue_draw_batch_t *batch, uint32_t count,
                            rhi_texture_t texture, uint32_t depth)
{
    if (!count) return;
    if (hue_draw_new_span(batch, texture, depth)) {
        batch->spans[batch->span_count++] = (hue_draw_span_t){
            batch->vertex_count, count, texture, depth
        };
    } else {
        batch->spans[batch->span_count - 1].count += count;
    }
    batch->vertex_count += count;
}

static unsigned hue_draw_outcode(const float *bounds, const hue_draw_vertex_t *v)
{
    return (v->clip[0] < bounds[0]) | ((v->clip[1] < bounds[1]) << 1) |
           ((v->clip[0] > bounds[2]) << 2) | ((v->clip[1] > bounds[3]) << 3);
}

static hue_draw_vertex_t hue_draw_intersection(const hue_draw_vertex_t *a,
                                              const hue_draw_vertex_t *b,
                                              unsigned axis, float edge)
{
    /* Use the same order on both sides of a shared edge. Double differences
     * also handle a segment spanning opposite finite float extremes. */
    if (a->clip[axis] > b->clip[axis]) {
        const hue_draw_vertex_t *tmp = a;
        a = b;
        b = tmp;
    }
    const double t = ((double)edge - a->clip[axis]) / ((double)b->clip[axis] - a->clip[axis]);
    hue_draw_vertex_t v = *a;
    const unsigned other = 1u - axis;
    v.clip[axis] = edge;
    v.clip[other] = (float)(a->clip[other] + t * ((double)b->clip[other] - a->clip[other]));
    for (unsigned i = 0; i < 2; ++i)
        v.uv[i] = (float)(a->uv[i] + t * ((double)b->uv[i] - a->uv[i]));
    for (unsigned i = 0; i < 4; ++i)
        v.color[i] = (float)(a->color[i] + t * ((double)b->color[i] - a->color[i]));
    return v;
}

/* Clipping a convex triangle against four half-planes yields at most seven
 * vertices. Only strictly crossing edges add vertices, so points already on
 * the boundary aren't emitted twice. Fully inside triangles stay in place. */
static const hue_draw_vertex_t *hue_draw_clip_triangle(const float *bounds,
    const hue_draw_vertex_t *triangle, hue_draw_vertex_t polygon[7], uint32_t *count)
{
    const unsigned a = hue_draw_outcode(bounds, triangle);
    const unsigned b = hue_draw_outcode(bounds, triangle + 1);
    const unsigned c = hue_draw_outcode(bounds, triangle + 2);
    if (a & b & c) return NULL;
    *count = 3;
    if (!(a | b | c)) return triangle;

    hue_draw_vertex_t scratch[7];
    const hue_draw_vertex_t *input = triangle;
    for (unsigned plane = 0; plane < 4; ++plane) {
        const unsigned axis = plane & 1u;
        const float edge = bounds[plane];
        hue_draw_vertex_t *output = (plane & 1u) ? polygon : scratch;
        const hue_draw_vertex_t *previous = input + *count - 1;
        uint32_t n = 0;
        for (uint32_t i = 0; i < *count; ++i) {
            const hue_draw_vertex_t *v = input + i;
            const float p = previous->clip[axis], q = v->clip[axis];
            if ((p < edge && q > edge) || (p > edge && q < edge))
                output[n++] = hue_draw_intersection(previous, v, axis, edge);
            if (plane < 2 ? q >= edge : q <= edge) output[n++] = *v;
            previous = v;
        }
        if (n < 3) return NULL;
        input = output;
        *count = n;
    }
    return polygon; /* The fourth pass always writes the caller's storage. */
}

/* Operate entirely in the uncommitted tail. First compact surviving triangles
 * and check the exact fan sizes. Each survivor consumes at least three vertices,
 * so expanding from the back cannot overwrite a triangle still to be read. */
static rhi_result_t hue_draw_commit_2d(hue_draw_batch_t *batch, uint32_t count,
                                       rhi_texture_t texture)
{
    if (batch->clipping) {
        const float *bounds = batch->clip_bounds;
        if (bounds[0] == bounds[2] || bounds[1] == bounds[3]) return RHI_OK;
        hue_draw_vertex_t *vertices = batch->vertices + batch->vertex_count;
        hue_draw_vertex_t polygon[7];
        uint32_t kept = 0, total = 0;
        for (uint32_t i = 0; i < count; i += 3) {
            uint32_t n;
            const hue_draw_vertex_t *p = hue_draw_clip_triangle(bounds, vertices + i, polygon, &n);
            if (!p) continue;
            total += (n - 2) * 3;
            if (total > HUE_DRAW_MAX_VERTICES - batch->vertex_count) return RHI_ERROR_LIMIT;
            if (n > 3) p = vertices + i;
            if (p != vertices + kept) memcpy(vertices + kept, p, 3 * sizeof(*p));
            kept += 3;
        }
        count = total;
        while (total > kept) {
            uint32_t n;
            kept -= 3;
            const hue_draw_vertex_t *p = hue_draw_clip_triangle(bounds, vertices + kept, polygon, &n);
            if (!p || (n - 2) * 3 > total - kept) return RHI_ERROR_INVALID_STATE;
            total -= (n - 2) * 3;
            for (uint32_t i = 2; i < n; ++i) {
                hue_draw_vertex_t *dst = vertices + total + (i - 2) * 3;
                dst[0] = p[0];
                dst[1] = p[i - 1];
                dst[2] = p[i];
            }
        }
    }
    hue_draw_commit(batch, count, texture, 0);
    return RHI_OK;
}

static hue_draw_vertex_t hue_draw_vertex2(float x, float y, float u, float v,
                                          const struct Color *color)
{
    return (hue_draw_vertex_t){
        {x, y, 0.0f, 1.0f}, {u, v},
        {color->red, color->green, color->blue, color->alpha}
    };
}

static hue_draw_vertex_t hue_draw_vertex2_values(float x, float y, float u, float v,
                                                  float red, float green, float blue, float alpha)
{
    return (hue_draw_vertex_t){{x, y, 0.0f, 1.0f}, {u, v}, {red, green, blue, alpha}};
}

static rhi_result_t hue_draw_quad(const hue_draw_batch_t *batch, hue_draw_vertex_t *out,
                                 float x, float y, float width, float height,
                                 hue_font_uv_t uv, const struct Color *color)
{
    const float left = x * batch->clip_scale_x - 1.0f;
    const float right = (x + width) * batch->clip_scale_x - 1.0f;
    const float top = y * batch->clip_scale_y - 1.0f;
    const float bottom = (y + height) * batch->clip_scale_y - 1.0f;
    if (!isfinite(left) || !isfinite(right) || !isfinite(top) || !isfinite(bottom))
        return RHI_ERROR_INVALID_ARGUMENT;
    out[0] = hue_draw_vertex2(left, top, uv.u0, uv.v0, color);
    out[1] = hue_draw_vertex2(right, top, uv.u1, uv.v0, color);
    out[2] = hue_draw_vertex2(right, bottom, uv.u1, uv.v1, color);
    out[3] = out[0];
    out[4] = out[2];
    out[5] = hue_draw_vertex2(left, bottom, uv.u0, uv.v1, color);
    return RHI_OK;
}

static rhi_result_t hue_draw_rect_or_sprite(hue_draw_batch_t *batch, rhi_texture_t texture,
                                           float x, float y, float width, float height,
                                           hue_font_uv_t uv, const struct Color *color)
{
    rhi_result_t result;
    if (!(width > 0.0f && height > 0.0f) || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_draw_room(batch, 6, texture, 0);
    if (result != RHI_OK) return result;
    result = hue_draw_quad(batch, batch->vertices + batch->vertex_count,
                           x, y, width, height, uv, color);
    if (result != RHI_OK) return result;
    return hue_draw_commit_2d(batch, 6, texture);
}

int32_t hue_draw_rect(void *opaque, float x, float y, float width, float height,
                      const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    return hue_draw_rect_or_sprite(batch, batch ? batch->atlas : 0,
                                   x, y, width, height, hue_draw_solid, color);
}

int32_t hue_draw_triangle(void *opaque, float x0, float y0, float x1, float y1,
                          float x2, float y2, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    const float coords[3][2] = {{x0, y0}, {x1, y1}, {x2, y2}};
    uint32_t i;
    rhi_result_t result = hue_draw_room(batch, 3, batch ? batch->atlas : 0, 0);
    if (result != RHI_OK) return result;
    if (!hue_draw_valid_color(color)) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 3; ++i) {
        const float x = coords[i][0] * batch->clip_scale_x - 1.0f;
        const float y = coords[i][1] * batch->clip_scale_y - 1.0f;
        if (!isfinite(x) || !isfinite(y)) return RHI_ERROR_INVALID_ARGUMENT;
        batch->vertices[batch->vertex_count + i] =
            hue_draw_vertex2(x, y, hue_draw_solid.u0, hue_draw_solid.v0, color);
    }
    return hue_draw_commit_2d(batch, 3, batch->atlas);
}

int32_t hue_draw_line(void *opaque, float x0, float y0, float x1, float y1,
                      float width, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    const float dx = x1 - x0, dy = y1 - y0;
    const float length = sqrtf(dx * dx + dy * dy);
    float nx, ny, px[4], py[4];
    rhi_result_t result;
    uint32_t i;
    if (!batch || !(width > 0.0f) || !isfinite(width) || !isfinite(x0) || !isfinite(y0) ||
        !isfinite(x1) || !isfinite(y1) || !isfinite(length) || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (length > 0.0f) { nx = -dy / length * width * 0.5f; ny = dx / length * width * 0.5f; }
    else { nx = width * 0.5f; ny = 0.0f; }
    px[0] = x0 + nx; py[0] = y0 + ny; px[1] = x1 + nx; py[1] = y1 + ny;
    px[2] = x1 - nx; py[2] = y1 - ny; px[3] = x0 - nx; py[3] = y0 - ny;
    for (i = 0; i < 4u; ++i) if (!isfinite(px[i]) || !isfinite(py[i])) return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_draw_room(batch, 6u, batch->atlas, 0u);
    if (result != RHI_OK) return result;
    for (i = 0; i < 4u; ++i) {
        px[i] = px[i] * batch->clip_scale_x - 1.0f; py[i] = py[i] * batch->clip_scale_y - 1.0f;
        if (!isfinite(px[i]) || !isfinite(py[i])) return RHI_ERROR_INVALID_ARGUMENT;
    }
    batch->vertices[batch->vertex_count + 0] = hue_draw_vertex2(px[0], py[0], hue_draw_solid.u0, hue_draw_solid.v0, color);
    batch->vertices[batch->vertex_count + 1] = hue_draw_vertex2(px[1], py[1], hue_draw_solid.u0, hue_draw_solid.v0, color);
    batch->vertices[batch->vertex_count + 2] = hue_draw_vertex2(px[2], py[2], hue_draw_solid.u0, hue_draw_solid.v0, color);
    batch->vertices[batch->vertex_count + 3] = hue_draw_vertex2(px[0], py[0], hue_draw_solid.u0, hue_draw_solid.v0, color);
    batch->vertices[batch->vertex_count + 4] = hue_draw_vertex2(px[2], py[2], hue_draw_solid.u0, hue_draw_solid.v0, color);
    batch->vertices[batch->vertex_count + 5] = hue_draw_vertex2(px[3], py[3], hue_draw_solid.u0, hue_draw_solid.v0, color);
    return hue_draw_commit_2d(batch, 6u, batch->atlas);
}

int32_t hue_draw_circle(void *opaque, float x, float y, float radius, uint32_t segments,
                        const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    float points[HUE_DRAW_MAX_TESSELLATION][2];
    const float tau = 6.28318530717958647692f;
    uint32_t i;
    rhi_result_t result;
    if (!batch || !(radius > 0.0f) || !isfinite(x) || !isfinite(y) || !isfinite(radius) || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (segments < 3u) segments = 3u;
    if (segments > HUE_DRAW_MAX_TESSELLATION) segments = HUE_DRAW_MAX_TESSELLATION;
    for (i = 0; i < segments; ++i) {
        const float angle = tau * (float)i / (float)segments;
        points[i][0] = x + cosf(angle) * radius; points[i][1] = y + sinf(angle) * radius;
        if (!isfinite(points[i][0]) || !isfinite(points[i][1])) return RHI_ERROR_INVALID_ARGUMENT;
    }
    result = hue_draw_room(batch, segments * 3u, batch->atlas, 0u);
    if (result != RHI_OK) return result;
    for (i = 0; i < segments; ++i) {
        const uint32_t next = (i + 1u) % segments;
        const float cx = x * batch->clip_scale_x - 1.0f, cy = y * batch->clip_scale_y - 1.0f;
        const float ax = points[i][0] * batch->clip_scale_x - 1.0f, ay = points[i][1] * batch->clip_scale_y - 1.0f;
        const float bx = points[next][0] * batch->clip_scale_x - 1.0f, by = points[next][1] * batch->clip_scale_y - 1.0f;
        if (!isfinite(cx) || !isfinite(cy) || !isfinite(ax) || !isfinite(ay) || !isfinite(bx) || !isfinite(by)) return RHI_ERROR_INVALID_ARGUMENT;
        batch->vertices[batch->vertex_count + i * 3u + 0] = hue_draw_vertex2(cx, cy, hue_draw_solid.u0, hue_draw_solid.v0, color);
        batch->vertices[batch->vertex_count + i * 3u + 1] = hue_draw_vertex2(ax, ay, hue_draw_solid.u0, hue_draw_solid.v0, color);
        batch->vertices[batch->vertex_count + i * 3u + 2] = hue_draw_vertex2(bx, by, hue_draw_solid.u0, hue_draw_solid.v0, color);
    }
    return hue_draw_commit_2d(batch, segments * 3u, batch->atlas);
}

int32_t hue_draw_rounded_rect(void *opaque, float x, float y, float width, float height,
                              float radius, uint32_t segments, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    float points[HUE_DRAW_MAX_TESSELLATION * 4u][2];
    const float pi = 3.14159265358979323846f;
    uint32_t corner, step, count;
    rhi_result_t result;
    if (!batch || !(width > 0.0f) || !(height > 0.0f) || radius < 0.0f || !isfinite(x) || !isfinite(y) ||
        !isfinite(width) || !isfinite(height) || !isfinite(radius) || !hue_draw_valid_color(color)) return RHI_ERROR_INVALID_ARGUMENT;
    if (segments < 1u) segments = 1u;
    if (segments > HUE_DRAW_MAX_TESSELLATION) segments = HUE_DRAW_MAX_TESSELLATION;
    if (radius > width * 0.5f) radius = width * 0.5f;
    if (radius > height * 0.5f) radius = height * 0.5f;
    count = segments * 4u;
    for (corner = 0; corner < 4u; ++corner) {
        const float cx = corner == 0u || corner == 3u ? x + radius : x + width - radius;
        const float cy = corner < 2u ? y + radius : y + height - radius;
        const float start = (float)corner * pi * 0.5f + pi;
        for (step = 0; step < segments; ++step) {
            const uint32_t index = corner * segments + step; const float angle = start + pi * 0.5f * (float)step / (float)segments;
            points[index][0] = cx + cosf(angle) * radius; points[index][1] = cy + sinf(angle) * radius;
            if (!isfinite(points[index][0]) || !isfinite(points[index][1])) return RHI_ERROR_INVALID_ARGUMENT;
        }
    }
    result = hue_draw_room(batch, count * 3u, batch->atlas, 0u); if (result != RHI_OK) return result;
    for (step = 0; step < count; ++step) {
        const uint32_t next = (step + 1u) % count;
        const float cx = (x + width * 0.5f) * batch->clip_scale_x - 1.0f, cy = (y + height * 0.5f) * batch->clip_scale_y - 1.0f;
        const float ax = points[step][0] * batch->clip_scale_x - 1.0f, ay = points[step][1] * batch->clip_scale_y - 1.0f;
        const float bx = points[next][0] * batch->clip_scale_x - 1.0f, by = points[next][1] * batch->clip_scale_y - 1.0f;
        if (!isfinite(cx) || !isfinite(cy) || !isfinite(ax) || !isfinite(ay) || !isfinite(bx) || !isfinite(by)) return RHI_ERROR_INVALID_ARGUMENT;
        batch->vertices[batch->vertex_count + step * 3u + 0] = hue_draw_vertex2(cx, cy, hue_draw_solid.u0, hue_draw_solid.v0, color);
        batch->vertices[batch->vertex_count + step * 3u + 1] = hue_draw_vertex2(ax, ay, hue_draw_solid.u0, hue_draw_solid.v0, color);
        batch->vertices[batch->vertex_count + step * 3u + 2] = hue_draw_vertex2(bx, by, hue_draw_solid.u0, hue_draw_solid.v0, color);
    }
    return hue_draw_commit_2d(batch, count * 3u, batch->atlas);
}

int32_t hue_draw_gradient_rect(void *opaque, float x, float y, float width, float height,
                               const struct Color *top_left, const struct Color *top_right,
                               const struct Color *bottom_right, const struct Color *bottom_left)
{
    hue_draw_batch_t *batch = opaque; float left, right, top, bottom; rhi_result_t result;
    if (!batch || !(width > 0.0f) || !(height > 0.0f) || !isfinite(x) || !isfinite(y) || !isfinite(width) || !isfinite(height) ||
        !hue_draw_valid_color(top_left) || !hue_draw_valid_color(top_right) || !hue_draw_valid_color(bottom_right) || !hue_draw_valid_color(bottom_left)) return RHI_ERROR_INVALID_ARGUMENT;
    left = x * batch->clip_scale_x - 1.0f; right = (x + width) * batch->clip_scale_x - 1.0f;
    top = y * batch->clip_scale_y - 1.0f; bottom = (y + height) * batch->clip_scale_y - 1.0f;
    if (!isfinite(left) || !isfinite(right) || !isfinite(top) || !isfinite(bottom)) return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_draw_room(batch, 6u, batch->atlas, 0u); if (result != RHI_OK) return result;
    batch->vertices[batch->vertex_count + 0] = hue_draw_vertex2_values(left, top, hue_draw_solid.u0, hue_draw_solid.v0, top_left->red, top_left->green, top_left->blue, top_left->alpha);
    batch->vertices[batch->vertex_count + 1] = hue_draw_vertex2_values(right, top, hue_draw_solid.u0, hue_draw_solid.v0, top_right->red, top_right->green, top_right->blue, top_right->alpha);
    batch->vertices[batch->vertex_count + 2] = hue_draw_vertex2_values(right, bottom, hue_draw_solid.u0, hue_draw_solid.v0, bottom_right->red, bottom_right->green, bottom_right->blue, bottom_right->alpha);
    batch->vertices[batch->vertex_count + 3] = batch->vertices[batch->vertex_count + 0]; batch->vertices[batch->vertex_count + 4] = batch->vertices[batch->vertex_count + 2];
    batch->vertices[batch->vertex_count + 5] = hue_draw_vertex2_values(left, bottom, hue_draw_solid.u0, hue_draw_solid.v0, bottom_left->red, bottom_left->green, bottom_left->blue, bottom_left->alpha);
    return hue_draw_commit_2d(batch, 6u, batch->atlas);
}

int32_t hue_draw_sprite(void *opaque, uint32_t texture, float x, float y,
                        float width, float height, const struct Color *color)
{
    const hue_font_uv_t uv = {0.0f, 0.0f, 1.0f, 1.0f};
    return hue_draw_rect_or_sprite(opaque, texture, x, y, width, height, uv, color);
}

/* Direction selects mirroring. All four endpoints must remain normalized. */
static int hue_draw_valid_region(float u0, float v0, float u1, float v1)
{
    return u0 >= 0.0f && u0 <= 1.0f && u1 >= 0.0f && u1 <= 1.0f && u0 != u1 &&
           v0 >= 0.0f && v0 <= 1.0f && v1 >= 0.0f && v1 <= 1.0f && v0 != v1;
}

int32_t hue_draw_sprite_region(void *opaque, uint32_t texture, float x, float y,
                               float width, float height, float u0, float v0, float u1, float v1,
                               const struct Color *color)
{
    const hue_font_uv_t uv = {u0, v0, u1, v1};
    if (!hue_draw_valid_region(u0, v0, u1, v1))
        return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_rect_or_sprite(opaque, texture, x, y, width, height, uv, color);
}

/* A sprite group is atomic: preflight the complete group, write only unused
 * vertex slots, and commit once. One texture and one color, arbitrary regions. */
struct SpriteQuad {float x,y,width,height,u0,v0,u1,v1;};
_Static_assert(sizeof(struct SpriteQuad)==32,"sprite quad ABI");
int32_t hue_draw_sprite_quads(void *opaque,uint32_t texture,const struct SpriteQuad *quads,uint64_t count,const struct Color *color)
{
    hue_draw_batch_t *batch=opaque;
    if(!batch||!batch->recording)return RHI_ERROR_INVALID_STATE;
    if(!texture)return RHI_ERROR_INVALID_HANDLE;
    if(!hue_draw_valid_color(color)||(count&&!quads))return RHI_ERROR_INVALID_ARGUMENT;
    if(count>HUE_DRAW_MAX_VERTICES/6u)return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    const uint32_t vertices=(uint32_t)count*6u;
    rhi_result_t result=hue_draw_room(batch,vertices,texture,0u);
    if(result!=RHI_OK)return result;
    for(uint32_t i=0;i<(uint32_t)count;++i){
        const struct SpriteQuad *q=quads+i;
        if(!(q->width>0.0f)||!(q->height>0.0f)||!isfinite(q->width)||!isfinite(q->height)||
           !isfinite(q->x)||!isfinite(q->y)||
           !hue_draw_valid_region(q->u0,q->v0,q->u1,q->v1))return RHI_ERROR_INVALID_ARGUMENT;
        const hue_font_uv_t uv={q->u0,q->v0,q->u1,q->v1};
        result=hue_draw_quad(batch,batch->vertices+batch->vertex_count+i*6u,q->x,q->y,q->width,q->height,uv,color);
        if(result!=RHI_OK)return result;
    }
    return hue_draw_commit_2d(batch, vertices, texture);
}

int32_t hue_draw_sprite_transformed(void *opaque, uint32_t texture, float width, float height,
                                    const float *matrix, uint64_t matrix_count, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    const hue_font_uv_t uv = {0.0f, 0.0f, 1.0f, 1.0f};
    float xy[4][2];
    uint32_t i;
    rhi_result_t result;
    if (!batch || !matrix || matrix_count != 9u || !(width > 0.0f) || !(height > 0.0f) ||
        !isfinite(width) || !isfinite(height) || !hue_draw_valid_color(color)) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 9u; ++i) if (!isfinite(matrix[i])) return RHI_ERROR_INVALID_ARGUMENT;
    xy[0][0] = matrix[2];
    xy[0][1] = matrix[5];
    xy[1][0] = matrix[0] * width + matrix[2];
    xy[1][1] = matrix[3] * width + matrix[5];
    xy[2][0] = matrix[1] * height + matrix[2];
    xy[2][1] = matrix[4] * height + matrix[5];
    xy[3][0] = matrix[0] * width + matrix[1] * height + matrix[2];
    xy[3][1] = matrix[3] * width + matrix[4] * height + matrix[5];
    for (i = 0; i < 4u; ++i) if (!isfinite(xy[i][0]) || !isfinite(xy[i][1])) return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_draw_room(batch, 6u, texture, 0u); if (result != RHI_OK) return result;
    for (i = 0; i < 4u; ++i) {
        xy[i][0] = xy[i][0] * batch->clip_scale_x - 1.0f;
        xy[i][1] = xy[i][1] * batch->clip_scale_y - 1.0f;
        if (!isfinite(xy[i][0]) || !isfinite(xy[i][1])) return RHI_ERROR_INVALID_ARGUMENT;
    }
    batch->vertices[batch->vertex_count + 0] = hue_draw_vertex2(xy[0][0], xy[0][1], uv.u0, uv.v0, color);
    batch->vertices[batch->vertex_count + 1] = hue_draw_vertex2(xy[1][0], xy[1][1], uv.u1, uv.v0, color);
    batch->vertices[batch->vertex_count + 2] = hue_draw_vertex2(xy[3][0], xy[3][1], uv.u1, uv.v1, color);
    batch->vertices[batch->vertex_count + 3] = batch->vertices[batch->vertex_count + 0];
    batch->vertices[batch->vertex_count + 4] = batch->vertices[batch->vertex_count + 2];
    batch->vertices[batch->vertex_count + 5] = hue_draw_vertex2(xy[2][0], xy[2][1], uv.u0, uv.v1, color);
    return hue_draw_commit_2d(batch, 6u, texture);
}

int32_t hue_draw_sprite_transformed_mat3(void *opaque, uint32_t texture, float width, float height,
                                         const float *row_major, const struct Color *color)
{
    uint32_t i;
    if (!row_major) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 9u; ++i) if (!isfinite(row_major[i])) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_sprite_transformed(opaque, texture, width, height, row_major, 9u, color);
}

int32_t hue_draw_nine_slice(void *opaque, uint32_t texture, float x, float y,
                            float width, float height, float u0, float v0, float u1, float v1,
                            float left, float top, float right, float bottom,
                            const struct Color *color)
{
    float xs[4], ys[4], us[4], vs[4];
    uint32_t row, col;
    hue_draw_batch_t *batch = opaque;
    rhi_result_t result;
    if (!batch || !(width > 0.0f) || !(height > 0.0f) || left < 0.0f || top < 0.0f || right < 0.0f || bottom < 0.0f ||
        !isfinite(x) || !isfinite(y) || !isfinite(width) || !isfinite(height) || !isfinite(left) || !isfinite(top) ||
        !isfinite(right) || !isfinite(bottom) || !isfinite(u0) || !isfinite(v0) || !isfinite(u1) || !isfinite(v1) ||
        u0 < 0.0f || v0 < 0.0f || u1 > 1.0f || v1 > 1.0f || !(u1 > u0) || !(v1 > v0) || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (left + right > width) { const float scale = width / (left + right); left *= scale; right *= scale; }
    if (top + bottom > height) { const float scale = height / (top + bottom); top *= scale; bottom *= scale; }
    xs[0] = x; xs[1] = x + left; xs[2] = x + width - right; xs[3] = x + width;
    ys[0] = y; ys[1] = y + top; ys[2] = y + height - bottom; ys[3] = y + height;
    us[0] = u0; us[1] = u0 + (u1 - u0) * (left / width); us[2] = u1 - (u1 - u0) * (right / width); us[3] = u1;
    vs[0] = v0; vs[1] = v0 + (v1 - v0) * (top / height); vs[2] = v1 - (v1 - v0) * (bottom / height); vs[3] = v1;
    if (batch->span_count == HUE_DRAW_MAX_SPANS && hue_draw_new_span(batch, texture, 0u))
        return RHI_ERROR_LIMIT;
    if (batch->vertex_count > HUE_DRAW_MAX_VERTICES - 54u) return RHI_ERROR_LIMIT;
    result = hue_draw_room(batch, 54u, texture, 0u);
    if (result != RHI_OK) return result;
    for (row = 0; row < 3u; ++row) for (col = 0; col < 3u; ++col) {
        const hue_font_uv_t uv = {us[col], vs[row], us[col + 1u], vs[row + 1u]};
        result = hue_draw_quad(batch, batch->vertices + batch->vertex_count + (row * 3u + col) * 6u,
                               xs[col], ys[row], xs[col + 1u] - xs[col], ys[row + 1u] - ys[row], uv, color);
        if (result != RHI_OK) return result;
    }
    return hue_draw_commit_2d(batch, 54u, texture);
}

int32_t hue_draw_text(void *opaque, const uint8_t *bytes, uint64_t size,
                      float x, float y, float scale, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    const uint8_t *cursor = bytes;
    const uint8_t *end;
    uint32_t count = 0;
    float pen_x = x;
    float pen_y = y;
    rhi_result_t result;
    if (!(scale > 0.0f) || !isfinite(scale) || !isfinite(x) || !isfinite(y) ||
        !hue_draw_valid_color(color) || (size && !bytes) || size > SIZE_MAX)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (!batch || !batch->recording) return RHI_ERROR_INVALID_STATE;
    if (!size) return RHI_OK;
    end = bytes + (size_t)size;
    while (cursor < end) {
        const uint32_t scalar = hue_font_decode(&cursor, end);
        if (scalar == '\n') {
            pen_x = x;
            pen_y += HUE_FONT_LINE_HEIGHT * scale;
        } else if (scalar != '\r') {
            if (scalar != ' ') {
                result = hue_draw_room(batch, count + 6, batch->atlas, 0);
                if (result != RHI_OK) return result;
                result = hue_draw_quad(batch, batch->vertices + batch->vertex_count + count,
                                       pen_x, pen_y, HUE_FONT_GLYPH_WIDTH * scale,
                                       HUE_FONT_GLYPH_HEIGHT * scale, hue_font_glyph(scalar), color);
                if (result != RHI_OK) return result;
                count += 6;
            }
            pen_x += HUE_FONT_ADVANCE * scale;
        }
    }
    return hue_draw_commit_2d(batch, count, batch->atlas);
}

static rhi_result_t hue_draw_transform(float clip[4], const float xyz[3], const float mvp[16])
{
    uint32_t i;
    for (i = 0; i < 4; ++i) {
        clip[i] = mvp[i] * xyz[0] + mvp[i + 4] * xyz[1] + mvp[i + 8] * xyz[2] + mvp[i + 12];
        if (!isfinite(clip[i])) return RHI_ERROR_INVALID_ARGUMENT;
    }
    return RHI_OK;
}

static void hue_draw_row_major_to_column_major(const float *row, float column[16]);

static hue_draw_vertex_t hue_draw_vertex3(const float clip[4], const struct Color *color)
{
    return (hue_draw_vertex_t){
        {clip[0], clip[1], clip[2], clip[3]}, {hue_draw_solid.u0, hue_draw_solid.v0},
        {color->red, color->green, color->blue, color->alpha}
    };
}

int32_t hue_draw_triangles(void *opaque, const float *xyz, uint64_t xyz_count,
                           const float *mvp, uint64_t mvp_count, const struct Color *color)
{
    hue_draw_batch_t *batch = opaque;
    uint32_t count;
    uint32_t i;
    rhi_result_t result;
    if (!xyz || !mvp || !xyz_count || xyz_count % 9 || mvp_count != 16 || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (xyz_count / 3 > HUE_DRAW_MAX_VERTICES) return RHI_ERROR_LIMIT;
    count = (uint32_t)(xyz_count / 3);
    result = hue_draw_room(batch, count, batch ? batch->atlas : 0, 1);
    if (result != RHI_OK) return result;
    for (i = 0; i < count; ++i) {
        float clip[4];
        result = hue_draw_transform(clip, xyz + 3 * i, mvp);
        if (result != RHI_OK) return result;
        batch->vertices[batch->vertex_count + i] = hue_draw_vertex3(clip, color);
    }
    hue_draw_commit(batch, count, batch->atlas, 1);
    return RHI_OK;
}

/* A small post-transform cache reuses shared indexed vertices. Only the
 * uncommitted batch tail is touched until every instance has succeeded. */
static int32_t hue_draw_indexed(hue_draw_batch_t *batch, const float *xyz, uint64_t xyz_count,
                                const uint32_t *indices, uint64_t index_count,
                                const float *transforms, uint64_t instances, int row_major,
                                const struct Color *color)
{
    enum { CACHE_SIZE = 32 };
    uint32_t first, count, instance, i;
    rhi_result_t result;
    if (!batch || !xyz || !xyz_count || xyz_count % 3u || xyz_count / 3u > UINT32_MAX ||
        !indices || !index_count || index_count % 3u || !transforms || !instances ||
        !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (index_count > HUE_DRAW_MAX_VERTICES || instances > HUE_DRAW_MAX_VERTICES / index_count)
        return RHI_ERROR_LIMIT;
    count = (uint32_t)(index_count * instances);
    result = hue_draw_room(batch, count, batch->atlas, 1u);
    if (result != RHI_OK) return result;
    for (i = 0; i < index_count; ++i)
        if (indices[i] >= xyz_count / 3u) return RHI_ERROR_INVALID_ARGUMENT;
    first = batch->vertex_count;
    for (instance = 0; instance < instances; ++instance) {
        uint32_t latest[CACHE_SIZE] = {0};
        float matrix[16];
        const float *mvp = transforms + (size_t)instance * 16u;
        if (row_major) {
            hue_draw_row_major_to_column_major(mvp, matrix);
            mvp = matrix;
        }
        for (i = 0; i < index_count; ++i) {
            const uint32_t source = indices[i];
            const uint32_t slot = source % CACHE_SIZE;
            const uint32_t saved = latest[slot];
            if (saved && indices[saved - 1u] == source) {
                batch->vertices[first + i] = batch->vertices[first + saved - 1u];
            } else {
                float clip[4];
                result = hue_draw_transform(clip, xyz + (size_t)source * 3u, mvp);
                if (result != RHI_OK) return result;
                batch->vertices[first + i] = hue_draw_vertex3(clip, color);
                latest[slot] = i + 1u;
            }
        }
        first += (uint32_t)index_count;
    }
    hue_draw_commit(batch, count, batch->atlas, 1u);
    return RHI_OK;
}

int32_t hue_draw_mesh(void *opaque, const float *xyz, uint64_t xyz_count,
                      const uint32_t *indices, uint64_t index_count, const float *mvp,
                      uint64_t mvp_count, const struct Color *color)
{
    if (mvp_count != 16u) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_indexed(opaque, xyz, xyz_count, indices, index_count, mvp, 1u, 0, color);
}

int32_t hue_draw_mesh_mat4(void *opaque, const float *xyz, uint64_t xyz_count,
                           const uint32_t *indices, uint64_t index_count,
                           const float *row_major, const struct Color *color)
{
    return hue_draw_indexed(opaque, xyz, xyz_count, indices, index_count, row_major, 1u, 1, color);
}

int32_t hue_draw_mesh_instanced(void *opaque, const float *xyz, uint64_t xyz_count,
                                const uint32_t *indices, uint64_t index_count,
                                const float *transforms, uint64_t transform_count,
                                const struct Color *color)
{
    if (transform_count % 16u) return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_indexed(opaque, xyz, xyz_count, indices, index_count, transforms,
                            transform_count / 16u, 0, color);
}

int32_t hue_draw_mesh_instanced_mat4(void *opaque, const float *xyz, uint64_t xyz_count,
                                     const uint32_t *indices, uint64_t index_count,
                                     const float *row_major, uint64_t instances,
                                     const struct Color *color)
{
    return hue_draw_indexed(opaque, xyz, xyz_count, indices, index_count, row_major,
                            instances, 1, color);
}

int32_t hue_draw_plane(void *opaque, float width, float height, const float *mvp,
                       uint64_t mvp_count, const struct Color *color)
{
    const float half_x = width * 0.5f;
    const float half_y = height * 0.5f;
    const float positions[12] = {
        -half_x, -half_y, 0.0f, half_x, -half_y, 0.0f,
        half_x, half_y, 0.0f, -half_x, half_y, 0.0f
    };
    const uint32_t indices[6] = {0, 1, 2, 0, 2, 3};
    if (!(width > 0.0f) || !(height > 0.0f) || !isfinite(width) || !isfinite(height))
        return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_mesh(opaque, positions, 12u, indices, 6u, mvp, mvp_count, color);
}

int32_t hue_draw_plane_mat4(void *opaque, float width, float height,
                            const float *row_major, const struct Color *color)
{
    float matrix[16];
    uint32_t i;
    if (!row_major) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 16u; ++i) if (!isfinite(row_major[i])) return RHI_ERROR_INVALID_ARGUMENT;
    hue_draw_row_major_to_column_major(row_major, matrix);
    return hue_draw_plane(opaque, width, height, matrix, 16u, color);
}

int32_t hue_draw_cube(void *opaque, float size, const float *mvp, uint64_t mvp_count,
                      const struct Color *color)
{
    static const int corners[8][3] = {
        {-1, -1, -1}, {1, -1, -1}, {1, 1, -1}, {-1, 1, -1},
        {-1, -1,  1}, {1, -1,  1}, {1, 1,  1}, {-1, 1,  1}
    };
    static const uint8_t faces[6][4] = {
        {0, 3, 2, 1}, {4, 5, 6, 7}, {0, 4, 7, 3},
        {1, 2, 6, 5}, {0, 1, 5, 4}, {3, 7, 6, 2}
    };
    static const uint8_t indices[6] = {0, 1, 2, 0, 2, 3};
    static const float shades[6] = {0.8f, 0.65f, 0.56f, 0.9f, 0.45f, 1.0f};
    hue_draw_batch_t *batch = opaque;
    const float half = size * 0.5f;
    float clip[8][4];
    uint32_t corner;
    uint32_t face;
    rhi_result_t result;
    if (!(size > 0.0f) || !isfinite(size) || !mvp || mvp_count != 16 || !hue_draw_valid_color(color))
        return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_draw_room(batch, 36, batch ? batch->atlas : 0, 1);
    if (result != RHI_OK) return result;
    for (corner = 0; corner < 8; ++corner) {
        const int *sign = corners[corner];
        const float xyz[] = {half * (float)sign[0], half * (float)sign[1], half * (float)sign[2]};
        result = hue_draw_transform(clip[corner], xyz, mvp);
        if (result != RHI_OK) return result;
    }
    for (face = 0; face < 6; ++face) {
        const float shade = shades[face];
        const struct Color tint = {
            color->red * shade, color->green * shade, color->blue * shade, color->alpha
        };
        uint32_t vertex;
        for (vertex = 0; vertex < 6; ++vertex) {
            const uint32_t index = faces[face][indices[vertex]];
            batch->vertices[batch->vertex_count + face * 6 + vertex] =
                hue_draw_vertex3(clip[index], &tint);
        }
    }
    hue_draw_commit(batch, 36, batch->atlas, 1);
    return RHI_OK;
}

static void hue_draw_row_major_to_column_major(const float *row, float column[16])
{
    uint32_t i;
    for (i = 0; i < 4u; ++i) {
        column[i] = row[i * 4u + 0u];
        column[i + 4u] = row[i * 4u + 1u];
        column[i + 8u] = row[i * 4u + 2u];
        column[i + 12u] = row[i * 4u + 3u];
    }
}

int32_t hue_draw_cube_mat4(void *opaque, float size, const float *row_major,
                           const struct Color *color)
{
    float matrix[16];
    uint32_t i;
    if (!row_major) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 16u; ++i) if (!isfinite(row_major[i])) return RHI_ERROR_INVALID_ARGUMENT;
    hue_draw_row_major_to_column_major(row_major, matrix);
    return hue_draw_cube(opaque, size, matrix, 16u, color);
}

int32_t hue_draw_triangles_mat4(void *opaque, const float *xyz, uint64_t xyz_count,
                                const float *row_major, const struct Color *color)
{
    float matrix[16];
    uint32_t i;
    if (!row_major) return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < 16u; ++i) if (!isfinite(row_major[i])) return RHI_ERROR_INVALID_ARGUMENT;
    hue_draw_row_major_to_column_major(row_major, matrix);
    return hue_draw_triangles(opaque, xyz, xyz_count, matrix, 16u, color);
}

int32_t hue_draw_flush(void *device, void *opaque)
{
    hue_draw_batch_t *batch = opaque;
    rhi_result_t result;
    rhi_buffer_t buffer;
    rhi_pipeline_t active = 0;
    uint32_t i;
    if (!device || !batch || batch->owner != (uintptr_t)device)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (!batch->recording) return RHI_ERROR_INVALID_STATE;
    /* An error may occur after earlier runs were recorded; never replay them. */
    batch->recording = 0;
    if (!batch->vertex_count) return RHI_OK;

    result = rhi_upload_buffer(device, batch->vertices,
                               batch->vertex_count * sizeof(batch->vertices[0]), &buffer);
    if (result != RHI_OK) return result;
    for (i = 0; i < batch->span_count; ++i) {
        const hue_draw_span_t *span = &batch->spans[i];
        const rhi_pipeline_t pipeline = span->depth ? batch->geometry : batch->overlay;
        const uint32_t draw_data[] = {buffer, span->texture, batch->nearest, span->first};
        if (active != pipeline) {
            result = rhi_set_pipeline(device, pipeline);
            if (result != RHI_OK) return result;
            active = pipeline;
        }
        result = rhi_push_constants(device, draw_data, batch->draw_bytes);
        if (result != RHI_OK) return result;
        result = rhi_draw(device, span->count, span->first & batch->first_mask);
        if (result != RHI_OK) return result;
    }
    return RHI_OK;
}

#include "hue_typeface_draw.h"
