/* Focused native check for std::render::indexed.
 * Uses the backend-neutral RHI with a no-op indexed provider so the fused
 * result, stats, and boundary cost can be checked without a GPU fixture.
 */
#include "../../std/src/render/native/rhi.h"
int32_t hue_render_indexed_submit(void *, const uint32_t *, uint64_t, uint32_t, uint32_t, uint32_t);

#include <stdio.h>
#include <windows.h>

static rhi_result_t ok_init(const rhi_device_desc_t *desc, void **out)
{
    (void)desc;
    *out = (void *)1;
    return RHI_OK;
}
static void ok_shutdown(void *state) { (void)state; }
static uint32_t ok_bindless(const void *state) { (void)state; return 1; }
static rhi_result_t ok_buffer(void *s, const rhi_buffer_desc_t *d, rhi_buffer_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t ok_texture(void *s, const rhi_texture_desc_t *d, rhi_texture_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t ok_sampler(void *s, const rhi_sampler_desc_t *d, rhi_sampler_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t ok_pipeline(void *s, const rhi_pipeline_desc_t *d, rhi_pipeline_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t ok_destroy_buffer(void *s, rhi_buffer_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t ok_destroy_texture(void *s, rhi_texture_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t ok_destroy_sampler(void *s, rhi_sampler_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t ok_destroy_pipeline(void *s, rhi_pipeline_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t ok_upload(void *s, const void *d, size_t n, rhi_buffer_t *o)
{ (void)s; (void)d; (void)n; *o = 1; return RHI_OK; }
static rhi_result_t ok_frame(void *s) { (void)s; return RHI_OK; }
static rhi_result_t ok_pass(void *s, const rhi_pass_desc_t *d)
{ (void)s; (void)d; return RHI_OK; }
static rhi_result_t ok_set_pipeline(void *s, rhi_pipeline_t p)
{ (void)s; return p ? RHI_OK : RHI_ERROR_INVALID_HANDLE; }
static rhi_result_t ok_push(void *s, const void *d, uint32_t n)
{ (void)s; (void)d; (void)n; return RHI_OK; }
static rhi_result_t ok_draw(void *s, uint32_t n, uint32_t first)
{ (void)s; (void)n; (void)first; return RHI_OK; }
static rhi_result_t ok_indexed(void *s, rhi_buffer_t h, uint32_t n, uint32_t first,
                               int32_t base, uint32_t instances, uint32_t first_instance)
{
    (void)s; (void)first; (void)base; (void)first_instance;
    return h && n && instances ? RHI_OK : RHI_ERROR_INVALID_ARGUMENT;
}

static const rhi_backend_ext_t backend = {
    .core = {
        RHI_BACKEND_INDEXED_ABI_VERSION,
        ok_init, ok_shutdown, ok_bindless,
        ok_buffer, ok_texture, ok_sampler, ok_pipeline,
        ok_destroy_buffer, ok_destroy_texture, ok_destroy_sampler, ok_destroy_pipeline,
        ok_upload, ok_frame, ok_pass, ok_set_pipeline, ok_push, ok_draw,
        ok_frame, ok_frame,
    },
    .draw_indexed = ok_indexed,
};

/* Link the real exports as separate translation units, as Hue does. */
int32_t hue_render_push_constants(void *, const uint32_t *, uint64_t);
int32_t hue_render_draw_indexed(void *, uint32_t, uint32_t, uint32_t, int32_t, uint32_t, uint32_t);

static int setup(rhi_t **out)
{
    rhi_device_desc_t desc = {0};
    rhi_pass_desc_t pass = {{0, 0, 0, 1}};
    desc.backend = &backend.core;
    if (rhi_init(&desc, out) != RHI_OK)
        return 0;
    if (rhi_begin_frame(*out) != RHI_OK || rhi_begin_pass(*out, &pass) != RHI_OK ||
        rhi_set_pipeline(*out, 1) != RHI_OK) {
        rhi_shutdown(*out);
        return 0;
    }
    return 1;
}

static uint64_t ticks(void)
{
    LARGE_INTEGER value;
    QueryPerformanceCounter(&value);
    return (uint64_t)value.QuadPart;
}

int main(void)
{
    const uint32_t words[4] = {1, 2, 3, 4};
    rhi_t *rhi = NULL;
    if (hue_render_indexed_submit(NULL, words, 1, 1, 3, 1) != RHI_ERROR_INVALID_ARGUMENT ||
        hue_render_indexed_submit((void *)1, words, RHI_MAX_PUSH_CONSTANTS / sizeof(*words) + 1,
                                  1, 3, 1) != RHI_ERROR_LIMIT)
        return 1;

    rhi_device_desc_t idle_desc = {.backend = &backend.core};
    if (rhi_init(&idle_desc, &rhi) != RHI_OK ||
        hue_render_indexed_submit(rhi, words, 1, 1, 3, 1) != RHI_ERROR_INVALID_STATE) {
        rhi_shutdown(rhi);
        return 1;
    }
    rhi_shutdown(rhi);

    if (!setup(&rhi)) return 1;

    if (hue_render_indexed_submit(rhi, words, 1, 1, 0, 1) != RHI_ERROR_INVALID_ARGUMENT) {
        rhi_shutdown(rhi);
        return 2;
    }

    if (hue_render_indexed_submit(rhi, words, 1, 0, 3, 1) != RHI_ERROR_INVALID_ARGUMENT ||
        hue_render_indexed_submit(rhi, words, 1, 1, 3, 0) != RHI_ERROR_INVALID_ARGUMENT ||
        hue_render_indexed_submit(rhi, NULL, 1, 1, 3, 1) != RHI_ERROR_INVALID_ARGUMENT)
        return 7;
    enum { count = 2000000 };
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    uint64_t start = ticks();
    for (uint32_t i = 0; i < count; ++i) {
        if (hue_render_push_constants(rhi, words, 4) != RHI_OK ||
            hue_render_draw_indexed(rhi, 1, 3, 0, 0, 1, 0) != RHI_OK) {
            rhi_shutdown(rhi);
            return 3;
        }
    }
    uint64_t split_ticks = ticks() - start;
    rhi_end_pass(rhi);
    rhi_end_frame(rhi);
    rhi_shutdown(rhi);

    if (!setup(&rhi)) return 4;
    start = ticks();
    for (uint32_t i = 0; i < count; ++i) {
        if (hue_render_indexed_submit(rhi, words, 4, 1, 3, 1) != RHI_OK) {
            rhi_shutdown(rhi);
            return 5;
        }
    }
    uint64_t fused_ticks = ticks() - start;
    rhi_stats_t stats;
    if (rhi_stats(rhi, &stats) != RHI_OK || stats.draws != count || stats.triangles != count) {
        rhi_shutdown(rhi);
        return 6;
    }
    if (hue_render_indexed_submit(rhi, words, 4, 1, 6, 5) != RHI_OK ||
        rhi_stats(rhi, &stats) != RHI_OK || stats.triangles != count + 10 || stats.draws != count + 1)
        return 8;
    rhi_end_pass(rhi);
    rhi_end_frame(rhi);
    rhi_shutdown(rhi);

    printf("PASS fused result/errors/stats split_ticks=%llu fused_ticks=%llu ratio=%.3f draws=%llu triangles=%llu\n",
           (unsigned long long)split_ticks, (unsigned long long)fused_ticks,
           split_ticks ? (double)fused_ticks / (double)split_ticks : 0.0,
           (unsigned long long)stats.draws, (unsigned long long)stats.triangles);
    (void)frequency;
    return 0;
}
