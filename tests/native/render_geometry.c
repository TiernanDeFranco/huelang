/* Strict C99 geometry regression for the fixed canvas batch. */
#ifdef NDEBUG
#error "assertions are required"
#endif
#define RHI_IMPLEMENTATION
#include "../../std/src/render/native/hue_draw.c"
#include <assert.h>
#include <stdio.h>

enum { PIPE_OVERLAY = 11, PIPE_GEOMETRY = 12, TEX_ATLAS = 13, SAMPLER = 14, UPLOAD = 15, TEX_SPRITE = 16 };

typedef struct geometry_probe {
    uint32_t pipelines;
    uint32_t uploads;
    uint32_t draws;
    size_t bytes;
    hue_draw_vertex_t *vertices;
    size_t vertex_count;
} geometry_probe_t;

static rhi_result_t geometry_init(const rhi_device_desc_t *desc, void **out)
{
    *out = desc->backend_user;
    return RHI_OK;
}
static void geometry_shutdown(void *state) { (void)state; }
static uint32_t geometry_bindless(const void *state) { (void)state; return 0; }
static rhi_result_t geometry_noop(void *state) { (void)state; return RHI_OK; }
static rhi_result_t geometry_pass(void *state, const rhi_pass_desc_t *desc) { (void)state; (void)desc; return RHI_OK; }
static rhi_result_t geometry_buffer(void *state, const rhi_buffer_desc_t *desc, rhi_buffer_t *out)
{ (void)state; (void)desc; (void)out; return RHI_ERROR_UNSUPPORTED; }
static rhi_result_t geometry_pipeline(void *state, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out)
{
    geometry_probe_t *probe = state;
    assert(desc->auto_bind_count == 3 && desc->push_size == 12);
    *out = probe->pipelines++ == 0 ? PIPE_OVERLAY : PIPE_GEOMETRY;
    return RHI_OK;
}
static rhi_result_t geometry_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{ (void)state; *out = desc->width == 1 ? TEX_SPRITE : TEX_ATLAS; return RHI_OK; }
static rhi_result_t geometry_sampler(void *state, const rhi_sampler_desc_t *desc, rhi_sampler_t *out)
{ (void)state; assert(desc->filter == RHI_FILTER_NEAREST); *out = SAMPLER; return RHI_OK; }
static rhi_result_t geometry_destroy(void *state, uint32_t handle)
{ (void)state; assert(handle >= PIPE_OVERLAY && handle <= TEX_SPRITE && handle != UPLOAD); return RHI_OK; }
static rhi_result_t geometry_upload(void *state, const void *data, size_t size, rhi_buffer_t *out)
{
    geometry_probe_t *probe = state;
    assert(size % sizeof(hue_draw_vertex_t) == 0 && size > 0);
    probe->vertices = (hue_draw_vertex_t *)(uintptr_t)data;
    probe->vertex_count = size / sizeof(hue_draw_vertex_t);
    probe->bytes = size;
    ++probe->uploads;
    *out = UPLOAD;
    return RHI_OK;
}
static rhi_result_t geometry_set_pipeline(void *state, rhi_pipeline_t pipeline)
{ (void)state; assert(pipeline == PIPE_OVERLAY || pipeline == PIPE_GEOMETRY); return RHI_OK; }
static rhi_result_t geometry_push(void *state, const void *data, uint32_t size)
{ (void)state; (void)data; assert(size == 12); return RHI_OK; }
static rhi_result_t geometry_draw(void *state, uint32_t count, uint32_t first)
{ geometry_probe_t *probe = state; assert(count && first < 16384); ++probe->draws; return RHI_OK; }

static const rhi_backend_t geometry_backend = {
    RHI_BACKEND_ABI_VERSION, geometry_init, geometry_shutdown, geometry_bindless,
    geometry_buffer, geometry_texture, geometry_sampler, geometry_pipeline,
    geometry_destroy, geometry_destroy, geometry_destroy, geometry_destroy,
    geometry_upload, geometry_noop, geometry_pass, geometry_set_pipeline,
    geometry_push, geometry_draw, geometry_noop, geometry_noop
};

int main(void)
{
    const struct AutoBind bindings[] = {{0, 0, 0}, {4, 1, 1}, {8, 2, 2}};
    const uint32_t spirv = 1;
    const uint8_t pixel[] = {255, 255, 255, 255};
    const struct Color red = {1.0f, 0.0f, 0.0f, 1.0f};
    const struct Color blue = {0.0f, 0.0f, 1.0f, 1.0f};
    const float triangle[] = {-1.0f, -1.0f, 0.0f, 1.0f, -1.0f, 0.0f, 0.0f, 1.0f, 0.0f};
    const uint32_t indices[] = {0, 1, 2, 0, 2, 1};
    const float identity3[] = {1, 0, 0, 0, 1, 0, 0, 0, 1};
    const float identity[] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    geometry_probe_t probe = {0};
    const rhi_device_desc_t config = {.backend = &geometry_backend, .backend_user = &probe};
    rhi_t *device;
    rhi_texture_t sprite;
    void *batch;
    int32_t status;
    uint32_t i;

    assert(rhi_init(&config, &device) == RHI_OK);
    assert(rhi_create_texture(device, &(rhi_texture_desc_t){1, 1, pixel}, &sprite) == RHI_OK);
    batch = hue_draw_open(device, &spirv, 1, &spirv, 1, &spirv, 1, &spirv, 1, bindings, 3, &status);
    assert(batch && status == RHI_OK);
    assert(rhi_begin_frame(device) == RHI_OK);
    assert(rhi_begin_pass(device, &(rhi_pass_desc_t){{0, 0, 0, 1}}) == RHI_OK);
    assert(hue_draw_begin(batch, 320, 200) == RHI_OK);
    {
        hue_draw_batch_t *recording = batch;
        float poses[32];
        memcpy(poses, identity, sizeof identity);
        memcpy(poses + 16, identity, sizeof identity);
        poses[19] = 3.0f;
        poses[23] = NAN;
        assert(hue_draw_mesh_instanced_mat4(batch, triangle, 9, indices, 6, poses, 2, &red)
               == RHI_ERROR_INVALID_ARGUMENT);
        assert(!recording->vertex_count && !recording->span_count);
        poses[23] = 0.0f;
        assert(hue_draw_mesh_instanced_mat4(batch, triangle, 9, indices, 6, poses, 2, &red) == RHI_OK);
        assert(recording->vertex_count == 12 && recording->vertices[0].clip[0] == -1.0f);
        assert(recording->vertices[3].clip[0] == -1.0f && recording->vertices[9].clip[0] == 2.0f);
    }
    assert(hue_draw_line(batch, 10, 20, 80, 40, 4, &red) == RHI_OK);
    assert(hue_draw_circle(batch, 100, 60, 20, 12, &red) == RHI_OK);
    assert(hue_draw_rounded_rect(batch, 130, 30, 80, 50, 10, 3, &red) == RHI_OK);
    assert(hue_draw_gradient_rect(batch, 220, 30, 60, 50, &red, &blue, &red, &blue) == RHI_OK);
    assert(hue_draw_sprite_region(batch, sprite, 10, 100, 32, 32, 0.1f, 0.2f, 0.8f, 0.9f, &red) == RHI_OK);
    assert(hue_draw_nine_slice(batch, sprite, 50, 100, 90, 40, 0, 0, 1, 1, 8, 8, 8, 8, &blue) == RHI_OK);
    assert(hue_draw_mesh(batch, triangle, 9, indices, 6, identity, 16, &red) == RHI_OK);
    assert(hue_draw_mesh_instanced(batch, triangle, 9, indices, 6, identity, 16, &blue) == RHI_OK);
    assert(hue_draw_sprite_transformed_mat3(batch, sprite, 16, 16, identity3, &red) == RHI_OK);
    assert(hue_draw_mesh_mat4(batch, triangle, 9, indices, 6, identity, &red) == RHI_OK);
    assert(hue_draw_plane_mat4(batch, 20, 20, identity, &blue) == RHI_OK);
    assert(hue_draw_cube_mat4(batch, 1, identity, &red) == RHI_OK);
    assert(hue_draw_triangles_mat4(batch, triangle, 9, identity, &blue) == RHI_OK);
    assert(hue_draw_flush(device, batch) == RHI_OK);
    assert(probe.uploads == 1 && probe.vertex_count == 225 && probe.bytes == 225u * sizeof(hue_draw_vertex_t));
    assert(probe.vertices[90].color[0] != probe.vertices[91].color[0]);
    assert(rhi_end_pass(device) == RHI_OK && rhi_end_frame(device) == RHI_OK);

    assert(rhi_begin_frame(device) == RHI_OK && rhi_begin_pass(device, &(rhi_pass_desc_t){{0, 0, 0, 1}}) == RHI_OK);
    assert(hue_draw_begin(batch, 320, 200) == RHI_OK);
    for (i = 0; i < 2730u; ++i) assert(hue_draw_rect(batch, 0, 0, 1, 1, &red) == RHI_OK);
    assert(hue_draw_line(batch, 0, 0, 1, 1, 1, &red) == RHI_ERROR_LIMIT);
    assert(hue_draw_triangle(batch, 0, 0, 1, 0, 0, 1, &red) == RHI_OK);
    assert(hue_draw_flush(device, batch) == RHI_OK);
    assert(rhi_end_pass(device) == RHI_OK && rhi_end_frame(device) == RHI_OK);
    hue_draw_close(batch);
    rhi_shutdown(device);
    puts("render geometry regression passed");
    return 0;
}
