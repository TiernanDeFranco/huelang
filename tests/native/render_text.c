/* Allocation-free wrapping, alignment and fallback regression.
 * cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_text.c -o target/render_text.exe */
#ifdef NDEBUG
#error "Assertions are required."
#endif
#define RHI_IMPLEMENTATION
#include "../../std/src/render/native/hue_typeface.c"
#include "../../std/src/render/native/hue_draw.c"
#include "../../std/src/render/native/hue_text_shape.c"
#include <assert.h>
#include <stdio.h>

typedef struct probe { uint32_t created, destroyed, destroyed_mask; } probe_t;

static rhi_result_t create_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{
    probe_t *probe = state;
    assert(desc && desc->width && desc->height && desc->rgba8);
    *out = ++probe->created;
    return RHI_OK;
}
static rhi_result_t destroy_texture(void *state, rhi_texture_t texture)
{
    probe_t *probe = state;
    assert(texture > 0 && texture <= 32u);
    assert((probe->destroyed_mask & (1u << (texture - 1u))) == 0);
    probe->destroyed_mask |= 1u << (texture - 1u);
    ++probe->destroyed;
    return RHI_OK;
}
static const rhi_backend_t backend = {
    .abi_version = RHI_BACKEND_ABI_VERSION,
    .create_texture = create_texture,
    .destroy_texture = destroy_texture
};

#define UTF8(s) (const uint8_t *)(s), (sizeof(s) - 1)

int main(void)
{
    const char *windows = getenv("WINDIR");
    char path[512];
    int length;
    int32_t status = 0;
    probe_t probe = {0};
    rhi_t device = {.backend = &backend, .state = &probe};
    hue_typeface_t *face;
    hue_typeface_t *fallback;
    hue_text_shape_t *shaped;
    struct Metrics measured, wrapped;
    hue_draw_batch_t batch = {0};
    const struct Color white = {1.0f, 1.0f, 1.0f, 1.0f};

    assert(windows);
    length = snprintf(path, sizeof path, "%s/Fonts/segoeui.ttf", windows);
    assert(length > 0 && (size_t)length < sizeof path);
    face = hue_typeface_load(&device, path, 24.0f, UTF8("Café"), &status);
    assert(face && status == RHI_OK);
    fallback = hue_typeface_load(&device, path, 24.0f, UTF8("Ω"), &status);
    assert(fallback && status == RHI_OK);
    assert(hue_typeface_set_fallback(face, fallback) == RHI_OK);
    assert(hue_typeface_set_fallback(face, face) == RHI_ERROR_INVALID_ARGUMENT);
    assert(hue_typeface_resolve(face, 0x3a9u).face == fallback);
    assert(hue_typeface_dispose(&device, fallback) == RHI_OK);
    hue_typeface_close(fallback);
    assert(hue_typeface_resolve(face, 0x3a9u).face == face);
    assert(hue_typeface_measure(face, UTF8(" "), 1.0f, &measured) == RHI_OK);
    assert(measured.width == face->glyphs[0].advance);
    assert(hue_typeface_measure(face, UTF8("\t"), 1.0f, &wrapped) == RHI_OK);
    assert(wrapped.width == measured.width);

    assert(hue_typeface_measure_layout(face, UTF8("one two three"), 1.0f,
                                       60.0f, &wrapped) == RHI_OK);
    assert(wrapped.width <= 60.001f && wrapped.height > face->line_height);
    assert(hue_typeface_measure(face, UTF8("one two three"), 1.0f, &measured) == RHI_OK);
    assert(measured.width > wrapped.width);
    assert(hue_typeface_measure(face, UTF8("line\n"), 1.0f, &measured) == RHI_OK);
    assert(measured.height >= 2.0f * face->line_height);

    batch.owner = (uintptr_t)&device;
    batch.overlay = batch.geometry = batch.atlas = batch.nearest = 1;
    assert(hue_draw_begin(&batch, 800, 600) == RHI_OK);
    assert(hue_typeface_draw_layout(&batch, face, UTF8("one two three"), 8.0f, 9.0f,
                                    1.0f, 60.0f, HUE_TEXT_ALIGN_CENTER, &white) == RHI_OK);
    assert(batch.vertex_count > 0 && batch.vertex_count % 6 == 0);
    assert(batch.span_count > 0);
    assert(hue_typeface_draw_layout(&batch, face, UTF8("one two three"), 0, 0,
                                    1.0f, 60.0f, 3, &white) == RHI_ERROR_INVALID_ARGUMENT);

    shaped = hue_text_shape_prepare(&device, (const uint8_t *)"Segoe UI", 9,
                                    UTF8("سلام fi"), 24.0f, &status);
    assert(shaped && status == RHI_OK && shaped->width > 0 && shaped->height > 0);
    assert(hue_text_draw_shaped(&batch, shaped, 10.0f, 12.0f, 1.0f, &white) == RHI_OK);
    assert(hue_text_shape_dispose(&device, shaped) == RHI_OK);
    hue_text_shape_close(shaped);
    assert(hue_typeface_dispose(&device, face) == RHI_OK);
    hue_typeface_close(face);
    assert(probe.created == probe.destroyed && probe.created == 3);
    puts("text wrapping, alignment and fallback passed");
    return 0;
}

