#ifdef _WIN32
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "hue_image.c"

#include <assert.h>
#include <stdio.h>

static const uint8_t png_1x1[] = {
    0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a,0x00,0x00,0x00,0x0d,0x49,0x48,0x44,0x52,
    0x00,0x00,0x00,0x01,0x00,0x00,0x00,0x01,0x08,0x04,0x00,0x00,0x00,0xb5,0x1c,0x0c,
    0x02,0x00,0x00,0x00,0x0b,0x49,0x44,0x41,0x54,0x78,0xda,0x63,0x64,0xf8,0x0f,0x00,
    0x01,0x05,0x01,0x01,0x27,0x18,0xe3,0x66,0x00,0x00,0x00,0x00,0x49,0x45,0x4e,0x44,
    0xae,0x42,0x60,0x82
};

typedef struct probe { uint32_t creates; uint32_t width, height; } probe_t;

static rhi_result_t init(const rhi_device_desc_t *desc, void **out)
{ (void)desc; *out = desc->backend_user; return RHI_OK; }
static void shutdown_backend(void *state) { (void)state; }
static uint32_t bindless(const void *state) { (void)state; return 1; }
static rhi_result_t noop_create_buffer(void *s, const rhi_buffer_desc_t *d, rhi_buffer_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t create_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{ probe_t *p = state; assert(desc->rgba8); p->width = desc->width; p->height = desc->height; ++p->creates; *out = 17; return RHI_OK; }
static rhi_result_t noop_create_sampler(void *s, const rhi_sampler_desc_t *d, rhi_sampler_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t noop_create_pipeline(void *s, const rhi_pipeline_desc_t *d, rhi_pipeline_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t noop_destroy(void *s, uint32_t h) { (void)s; (void)h; return RHI_OK; }
static rhi_result_t noop_upload(void *s, const void *d, size_t n, rhi_buffer_t *o)
{ (void)s; (void)d; (void)n; *o = 1; return RHI_OK; }
static rhi_result_t noop_call(void *s) { (void)s; return RHI_OK; }
static rhi_result_t noop_pass(void *s, const rhi_pass_desc_t *d) { (void)s; (void)d; return RHI_OK; }
static rhi_result_t noop_pipeline(void *s, rhi_pipeline_t p) { (void)s; (void)p; return RHI_OK; }
static rhi_result_t noop_push(void *s, const void *d, uint32_t n) { (void)s; (void)d; (void)n; return RHI_OK; }
static rhi_result_t noop_draw(void *s, uint32_t n, uint32_t f) { (void)s; (void)n; (void)f; return RHI_OK; }

int main(void)
{
    const rhi_backend_t backend = {
        RHI_BACKEND_ABI_VERSION, init, shutdown_backend, bindless,
        noop_create_buffer, create_texture, noop_create_sampler, noop_create_pipeline,
        noop_destroy, noop_destroy, noop_destroy, noop_destroy, noop_upload,
        noop_call, noop_pass, noop_pipeline, noop_push, noop_draw, noop_call, noop_call
    };
    probe_t probe = {0};
    rhi_device_desc_t desc = {0};
    rhi_t *device = NULL;
    hue_image_pixels_t image = {0};
    rhi_texture_t texture = 0;
    uint32_t width = 0, height = 0;
    int32_t status;
    desc.backend = &backend;
    desc.backend_user = &probe;
    assert(rhi_init(&desc, &device) == RHI_OK);
    status = hue_image_decode_bytes(png_1x1, sizeof(png_1x1), &image);
    assert(status == RHI_OK && image.width == 1 && image.height == 1 && image.size == 4);
    assert(image.rgba8[3] != 0);
    hue_image_free(&image);
    assert(hue_image_decode_bytes(png_1x1, 12, &image) < 0);
    assert(hue_image_load_texture(device, png_1x1, sizeof(png_1x1), &texture, &width, &height) == RHI_OK);
    assert(texture == 17 && width == 1 && height == 1 && probe.creates == 1);
    assert(hue_image_decode_bytes(NULL, sizeof(png_1x1), &image) < 0);
    rhi_shutdown(device);
    puts("WIC PNG decode and texture upload passed");
    return 0;
}
#else
int main(void) { return 0; }
#endif
