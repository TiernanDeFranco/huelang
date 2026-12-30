#define RHI_IMPLEMENTATION
#include "rhi.h"

#include <assert.h>
#include <string.h>

typedef struct probe {
    uint32_t target_created;
    uint32_t target_destroyed;
    uint32_t target_begun;
    uint32_t target_ended;
    uint32_t readback_calls;
    uint32_t texture;
} probe_t;

static rhi_result_t init_backend(const rhi_device_desc_t *desc, void **out)
{
    *out = desc->backend_user;
    return RHI_OK;
}
static void shutdown_backend(void *state) { (void)state; }
static uint32_t is_bindless(const void *state) { (void)state; return 1; }
static rhi_result_t create_buffer(void *s, const rhi_buffer_desc_t *d, rhi_buffer_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t create_texture(void *s, const rhi_texture_desc_t *d, rhi_texture_t *o)
{ (void)s; (void)d; *o = 2; return RHI_OK; }
static rhi_result_t create_sampler(void *s, const rhi_sampler_desc_t *d, rhi_sampler_t *o)
{ (void)s; (void)d; *o = 3; return RHI_OK; }
static rhi_result_t create_pipeline(void *s, const rhi_pipeline_desc_t *d, rhi_pipeline_t *o)
{ (void)s; (void)d; *o = 4; return RHI_OK; }
static rhi_result_t destroy_resource(void *s, uint32_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t upload_buffer(void *s, const void *d, size_t n, rhi_buffer_t *o)
{ (void)s; (void)d; (void)n; *o = 5; return RHI_OK; }
static rhi_result_t begin_frame(void *s) { (void)s; return RHI_OK; }
static rhi_result_t begin_pass(void *s, const rhi_pass_desc_t *d)
{ (void)s; (void)d; return RHI_OK; }
static rhi_result_t set_pipeline(void *s, rhi_pipeline_t p)
{ (void)s; (void)p; return RHI_OK; }
static rhi_result_t push_constants(void *s, const void *d, uint32_t n)
{ (void)s; (void)d; (void)n; return RHI_OK; }
static rhi_result_t draw(void *s, uint32_t n, uint32_t f)
{ (void)s; (void)n; (void)f; return RHI_OK; }
static rhi_result_t end_pass(void *s) { (void)s; return RHI_OK; }
static rhi_result_t end_frame(void *s) { (void)s; return RHI_OK; }

static rhi_result_t target_create(void *state, const rhi_target_desc_t *desc,
                                  rhi_target_t *target, rhi_texture_t *texture)
{
    probe_t *probe = state;
    assert(desc->width == 32 && desc->height == 16);
    ++probe->target_created;
    probe->texture = 27;
    *target = 11;
    *texture = probe->texture;
    return RHI_OK;
}
static rhi_result_t target_destroy(void *state, rhi_target_t target)
{
    probe_t *probe = state;
    assert(target == 11);
    ++probe->target_destroyed;
    return RHI_OK;
}
static rhi_result_t target_begin(void *state, rhi_target_t target, const float clear[4])
{
    probe_t *probe = state;
    assert(target == 11 && clear[3] == 1.0f);
    ++probe->target_begun;
    return RHI_OK;
}
static rhi_result_t target_end(void *state)
{
    probe_t *probe = state;
    ++probe->target_ended;
    return RHI_OK;
}
static rhi_result_t target_readback(void *state, rhi_target_t target,
                                    rhi_target_readback_desc_t *desc)
{
    probe_t *probe = state;
    assert(target == 11 && desc->size >= 4 && desc->row_pitch >= 4);
    memset(desc->pixels, 0x7f, desc->size);
    ++probe->readback_calls;
    return RHI_OK;
}
static rhi_texture_t target_texture(const void *state, rhi_target_t target)
{
    const probe_t *probe = state;
    return target == 11 ? probe->texture : 0;
}

static const rhi_backend_ext_t backend = {
    .core = {
        .abi_version = RHI_BACKEND_EXT_ABI_VERSION,
        .init = init_backend,
        .shutdown = shutdown_backend,
        .is_bindless = is_bindless,
        .create_buffer = create_buffer,
        .create_texture = create_texture,
        .create_sampler = create_sampler,
        .create_pipeline = create_pipeline,
        .destroy_buffer = destroy_resource,
        .destroy_texture = destroy_resource,
        .destroy_sampler = destroy_resource,
        .destroy_pipeline = destroy_resource,
        .upload_buffer = upload_buffer,
        .begin_frame = begin_frame,
        .begin_pass = begin_pass,
        .set_pipeline = set_pipeline,
        .push_constants = push_constants,
        .draw = draw,
        .end_pass = end_pass,
        .end_frame = end_frame
    },
    .targets = &(const rhi_target_backend_t){
        RHI_TARGET_BACKEND_LEGACY_ABI_VERSION, target_create, target_destroy,
        target_begin, target_end, target_readback, target_texture, NULL
    }
};

int main(void)
{
    probe_t probe = {0};
    rhi_device_desc_t desc = {0};
    rhi_t *rhi = NULL;
    rhi_target_desc_t target_desc = {32, 16, 1, RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t target = 0;
    rhi_texture_t texture = 0;
    uint8_t pixels[64] = {0};
    const float clear[4] = {0, 0, 0, 1};
    desc.backend = &backend.core;
    desc.backend_user = &probe;
    assert(rhi_init(&desc, &rhi) == RHI_OK);
    { rhi_texture_t depth=99; target=99; texture=99;
      assert(rhi_create_target_with_depth(rhi, &target_desc, &target, &texture, &depth) == RHI_ERROR_UNSUPPORTED);
      assert(!target && !texture && !depth); }
    assert(rhi_create_target(rhi, &target_desc, &target, &texture) == RHI_OK);
    assert(target == 11 && texture == 27 && probe.target_created == 1);
    assert(rhi_begin_target(rhi, target, clear) == RHI_ERROR_INVALID_STATE);
    assert(rhi_begin_frame(rhi) == RHI_OK);
    assert(rhi_begin_target(rhi, target, clear) == RHI_OK);
    assert(rhi_end_pass(rhi) == RHI_ERROR_INVALID_STATE);
    assert(rhi_set_pipeline(rhi, 4) == RHI_OK);
    assert(rhi_end_target(rhi) == RHI_OK);
    assert(rhi_end_frame(rhi) == RHI_OK);
    assert(rhi_target_texture(rhi, target) == texture);
    assert(rhi_target_readback(rhi, target,
                               &(rhi_target_readback_desc_t){pixels, sizeof pixels, 15}) ==
           RHI_ERROR_INVALID_ARGUMENT);
    assert(rhi_target_readback(rhi, target, &(rhi_target_readback_desc_t){pixels, sizeof pixels, 16}) == RHI_OK);
    assert(pixels[0] == 0x7f && probe.readback_calls == 1);
    assert(rhi_destroy_target(rhi, target) == RHI_OK);
    assert(probe.target_destroyed == 1);
    rhi_shutdown(rhi);
    return 0;
}
