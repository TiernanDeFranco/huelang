/* From the checkout root:
 *   cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_batch.c -o target/render_batch_test
 *   ./target/render_batch_test
 */
#ifdef NDEBUG
#error "This test requires assertions enabled."
#endif
#define RHI_IMPLEMENTATION
#include "../../std/src/render/native/hue_draw.c"

#include <assert.h>
#include <stdio.h>

enum {
    OVERLAY = 11,
    GEOMETRY = 12,
    ATLAS = 13,
    SAMPLER = 14,
    UPLOAD = 15,
    SPRITE = 16,
    CANVAS_VERTEX_BYTES = 10 * sizeof(float),
    MAX_FULL_QUADS = 16384 / 6
};

typedef struct {
    rhi_pipeline_t pipeline;
    rhi_texture_t texture;
    uint32_t first;
    uint32_t count;
} draw_call_t;

typedef struct {
    uint32_t pipeline_count;
    uint32_t upload_count;
    uint32_t bind_count;
    uint32_t draw_count;
    uint32_t destroyed;
    rhi_pipeline_t active_pipeline;
    uint32_t push[3];
    size_t uploaded_bytes;
    draw_call_t draws[3];
} probe_t;

static rhi_result_t init(const rhi_device_desc_t *desc, void **state)
{
    *state = desc->backend_user;
    return RHI_OK;
}

static void shutdown(void *state) { (void)state; }
static uint32_t is_bindless(const void *state) { (void)state; return 0; }
static rhi_result_t noop(void *state) { (void)state; return RHI_OK; }

static rhi_result_t begin_pass(void *state, const rhi_pass_desc_t *pass)
{
    (void)state;
    (void)pass;
    return RHI_OK;
}

static rhi_result_t create_buffer(void *state, const rhi_buffer_desc_t *desc, rhi_buffer_t *out)
{
    (void)state;
    (void)desc;
    (void)out;
    return RHI_ERROR_UNSUPPORTED;
}

static rhi_result_t create_pipeline(void *state, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out)
{
    probe_t *probe = state;
    assert(probe->pipeline_count < 2);
    assert(desc->auto_bind_count == 3 && desc->push_size == 12);
    assert(desc->alpha_blend == (probe->pipeline_count == 0));
    assert(desc->depth_test == (probe->pipeline_count == 1));
    *out = probe->pipeline_count++ == 0 ? OVERLAY : GEOMETRY;
    return RHI_OK;
}

static rhi_result_t create_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{
    (void)state;
    *out = desc->width == 1 && desc->height == 1 ? SPRITE : ATLAS;
    return RHI_OK;
}

static rhi_result_t create_sampler(void *state, const rhi_sampler_desc_t *desc, rhi_sampler_t *out)
{
    (void)state;
    assert(desc->filter == RHI_FILTER_NEAREST && desc->address == RHI_ADDRESS_CLAMP);
    *out = SAMPLER;
    return RHI_OK;
}

static rhi_result_t destroy(void *state, uint32_t handle)
{
    probe_t *probe = state;
    uint32_t bit;
    assert(handle >= OVERLAY && handle <= SPRITE && handle != UPLOAD);
    bit = UINT32_C(1) << handle;
    assert(!(probe->destroyed & bit));
    probe->destroyed |= bit;
    return RHI_OK;
}

static rhi_result_t upload(void *state, const void *data, size_t size, rhi_buffer_t *out)
{
    probe_t *probe = state;
    const hue_draw_vertex_t *vertices = data;
    const size_t count = size / CANVAS_VERTEX_BYTES;
    size_t i;
    assert(size && size % CANVAS_VERTEX_BYTES == 0);
    assert(vertices[0].clip[0] == -1.0f && vertices[0].clip[1] == -1.0f);
    assert(vertices[0].clip[3] == 1.0f && vertices[0].color[3] == 0.5f);
    if (probe->upload_count == 0) {
        assert(count == 60);
        /* The two glyphs and sprite have UVs. The rectangle shares the glyph
         * draw, but it and all cube faces carry the solid sentinel instead. */
        for (i = 0; i < count; ++i) {
            if (i >= 6 && i < 24) {
                assert(vertices[i].uv[0] >= 0.0f && vertices[i].uv[0] <= 1.0f);
                assert(vertices[i].uv[1] >= 0.0f && vertices[i].uv[1] <= 1.0f);
            } else {
                assert(vertices[i].uv[0] == -1.0f);
            }
            /* Flat interpolation requires one tint per triangle. */
            assert(memcmp(vertices[i].color, vertices[i - i % 3].color,
                          sizeof vertices[i].color) == 0);
        }
        assert(vertices[24].clip[0] == -0.375f && vertices[24].clip[2] == -0.375f);
        assert(vertices[26].clip[0] == 0.375f && vertices[26].clip[1] == 0.375f);
        assert(vertices[24].color[0] == 0.8f && vertices[59].color[0] == 1.0f);
    } else {
        assert(vertices[count - 1].uv[0] == -1.0f);
    }
    probe->uploaded_bytes = size;
    ++probe->upload_count;
    *out = UPLOAD;
    return RHI_OK;
}

static rhi_result_t set_pipeline(void *state, rhi_pipeline_t pipeline)
{
    probe_t *probe = state;
    probe->active_pipeline = pipeline;
    ++probe->bind_count;
    return RHI_OK;
}

static rhi_result_t push_constants(void *state, const void *data, uint32_t size)
{
    probe_t *probe = state;
    assert(size == sizeof probe->push);
    memcpy(probe->push, data, size);
    return RHI_OK;
}

static rhi_result_t draw(void *state, uint32_t count, uint32_t first)
{
    probe_t *probe = state;
    assert(probe->draw_count < 3 && probe->push[0] == UPLOAD && probe->push[2] == SAMPLER);
    probe->draws[probe->draw_count++] = (draw_call_t){
        probe->active_pipeline, probe->push[1], first, count
    };
    return RHI_OK;
}

static const rhi_backend_t backend = {
    .abi_version = RHI_BACKEND_ABI_VERSION,
    .init = init,
    .shutdown = shutdown,
    .is_bindless = is_bindless,
    .create_buffer = create_buffer,
    .create_texture = create_texture,
    .create_sampler = create_sampler,
    .create_pipeline = create_pipeline,
    .destroy_buffer = destroy,
    .destroy_texture = destroy,
    .destroy_sampler = destroy,
    .destroy_pipeline = destroy,
    .upload_buffer = upload,
    .begin_frame = noop,
    .begin_pass = begin_pass,
    .set_pipeline = set_pipeline,
    .push_constants = push_constants,
    .draw = draw,
    .end_pass = noop,
    .end_frame = noop
};

static void expect_draw(const probe_t *probe, uint32_t index, rhi_pipeline_t pipeline,
                        rhi_texture_t texture, uint32_t first, uint32_t count)
{
    const draw_call_t *call = &probe->draws[index];
    assert(index < probe->draw_count);
    assert(call->pipeline == pipeline && call->texture == texture);
    assert(call->first == first && call->count == count);
}

int main(void)
{
    const rhi_pass_desc_t pass = {.clear_color = {0, 0, 0, 1}};
    const struct AutoBind bindings[] = {
        {0, 0, RHI_RESOURCE_BUFFER}, {4, 1, RHI_RESOURCE_TEXTURE}, {8, 2, RHI_RESOURCE_SAMPLER}
    };
    const float model[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    const float triangle[9] = {-1, -1, 0, 1, -1, 0, 0, 1, 0};
    const struct Color color = {1.0f, 0.5f, 0.25f, 0.5f};
    const uint8_t white[] = {255, 255, 255, 255};
    const rhi_texture_desc_t sprite_desc = {1, 1, white};
    const uint32_t mock_spirv = 1;
    const uint32_t batch_resources = (UINT32_C(1) << OVERLAY) | (UINT32_C(1) << GEOMETRY) |
                                     (UINT32_C(1) << ATLAS) | (UINT32_C(1) << SAMPLER);
    probe_t probe = {0};
    probe_t other_probe = {0};
    const rhi_device_desc_t config = {.backend = &backend, .backend_user = &probe};
    const rhi_device_desc_t other_config = {.backend = &backend, .backend_user = &other_probe};
    rhi_t *device;
    rhi_t *other_device;
    rhi_texture_t sprite;
    rhi_result_t status;
    void *batch;
    uint32_t i;

    assert(rhi_init(&config, &device) == RHI_OK);
    assert(rhi_init(&other_config, &other_device) == RHI_OK);
    assert(rhi_create_texture(device, &sprite_desc, &sprite) == RHI_OK);
    batch = hue_draw_open(device, &mock_spirv, 1, &mock_spirv, 1, &mock_spirv, 1, &mock_spirv, 1,
                          bindings, 3, &status);
    assert(batch && status == RHI_OK && probe.pipeline_count == 2);

    assert(rhi_begin_frame(device) == RHI_OK && rhi_begin_pass(device, &pass) == RHI_OK);
    assert(hue_draw_begin(batch, 100, 200) == RHI_OK);
    assert(hue_draw_begin(batch, 100, 200) == RHI_ERROR_INVALID_STATE);
    assert(hue_draw_rect(batch, 0, 0, 25, 25, &color) == RHI_OK);
    assert(hue_draw_text(batch, (const uint8_t *)"A\nb", 3, 4, 5, 2, &color) == RHI_OK);
    assert(hue_draw_sprite(batch, sprite, 5, 2, 3, 2, &color) == RHI_OK);
    assert(hue_draw_cube(batch, 0.75f, model, 16, &color) == RHI_OK);
    assert(hue_draw_flush(other_device, batch) == RHI_ERROR_INVALID_ARGUMENT);
    assert(hue_draw_flush(device, batch) == RHI_OK);
    assert(probe.upload_count == 1 && probe.bind_count == 2 && probe.draw_count == 3);
    assert(probe.uploaded_bytes == 60 * CANVAS_VERTEX_BYTES);
    expect_draw(&probe, 0, OVERLAY, ATLAS, 0, 18);
    expect_draw(&probe, 1, OVERLAY, SPRITE, 18, 6);
    expect_draw(&probe, 2, GEOMETRY, ATLAS, 24, 36);
    assert(rhi_end_pass(device) == RHI_OK && rhi_end_frame(device) == RHI_OK);

    /* A rejected quad leaves space for a triangle and preserves prior vertices. */
    probe.draw_count = 0;
    assert(rhi_begin_frame(device) == RHI_OK && rhi_begin_pass(device, &pass) == RHI_OK);
    assert(hue_draw_begin(batch, 100, 100) == RHI_OK);
    for (i = 0; i < MAX_FULL_QUADS; ++i)
        assert(hue_draw_rect(batch, 0, 0, 1, 1, &color) == RHI_OK);
    assert(hue_draw_text(batch, (const uint8_t *)"A", 1, 0, 0, 1, &color) == RHI_ERROR_LIMIT);
    assert(hue_draw_triangle(batch, 0, 0, 1, 0, 1, 1, &color) == RHI_OK);
    assert(hue_draw_flush(device, batch) == RHI_OK);
    assert(probe.upload_count == 2 && probe.draw_count == 1);
    assert(probe.uploaded_bytes == (MAX_FULL_QUADS * 6u + 3) * CANVAS_VERTEX_BYTES);
    expect_draw(&probe, 0, OVERLAY, ATLAS, 0, MAX_FULL_QUADS * 6u + 3);
    assert(rhi_end_pass(device) == RHI_OK && rhi_end_frame(device) == RHI_OK);

    /* A failed corner transform must not consume a single vertex or run. */
    probe.draw_count = 0;
    assert(rhi_begin_frame(device) == RHI_OK && rhi_begin_pass(device, &pass) == RHI_OK);
    assert(hue_draw_begin(batch, 100, 100) == RHI_OK);
    assert(hue_draw_cube(batch, 1, (const float[16]){NAN}, 16, &color) == RHI_ERROR_INVALID_ARGUMENT);
    assert(hue_draw_triangles(batch, triangle, 9, model, 16, &color) == RHI_OK);
    assert(hue_draw_flush(device, batch) == RHI_OK);
    assert(probe.upload_count == 3 && probe.draw_count == 1);
    assert(probe.uploaded_bytes == 3 * CANVAS_VERTEX_BYTES);
    expect_draw(&probe, 0, GEOMETRY, ATLAS, 0, 3);
    assert(rhi_end_pass(device) == RHI_OK && rhi_end_frame(device) == RHI_OK);

    assert(hue_draw_dispose(other_device, batch) == RHI_ERROR_INVALID_ARGUMENT);
    assert(hue_draw_dispose(device, batch) == RHI_OK && probe.destroyed == batch_resources);
    assert(hue_draw_dispose(device, batch) == RHI_OK && probe.destroyed == batch_resources);
    assert(other_probe.destroyed == 0 && other_probe.upload_count == 0);
    assert(hue_draw_begin(batch, 100, 100) == RHI_ERROR_INVALID_STATE);
    hue_draw_close(batch);
    assert(rhi_destroy_texture(device, sprite) == RHI_OK);
    rhi_shutdown(other_device);
    rhi_shutdown(device);
    puts("render batch regression passed");
    return 0;
}
