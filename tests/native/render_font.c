/* Windows, from the checkout root. No Vulkan SDK or display required.
 *   cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_font.c -o target/render_font.exe
 *   ./target/render_font.exe
 * Optional first argument: a CFF OpenType font with Latin coverage.
 *   ./target/render_font.exe C:/Windows/Fonts/FrankRuhlHofshi-Regular.otf
 */
#ifdef NDEBUG
#error "This test requires assertions enabled."
#endif
#define RHI_IMPLEMENTATION
#include "../../std/src/render/native/hue_typeface.c"
#include "../../std/src/render/native/hue_draw.c"

#include <assert.h>
#include <stdio.h>

#define E_ACUTE "\xc3\xa9"
#define OMEGA "\xce\xa9"
#define MISSING "\xf4\x8f\xbf\xbf"
#define UTF8(s) (const uint8_t *)(s), (sizeof(s) - 1)

typedef struct atlas_probe {
    uint32_t created, destroyed;
    int fail_create;
} atlas_probe_t;

static rhi_result_t create_texture(void *state, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{
    atlas_probe_t *probe = state;
    const uint8_t *rgba = desc->rgba8;
    size_t i;
    uint32_t partial = 0;
    assert(desc->width && desc->height && rgba);
    if (probe->fail_create) return RHI_ERROR_OUT_OF_MEMORY;
    for (i = 0; i < (size_t)desc->width * desc->height; ++i, rgba += 4) {
        if (rgba[3] != 0) {
            assert(rgba[0] == 255 && rgba[1] == 255 && rgba[2] == 255);
            if (rgba[3] < 255) ++partial;
        }
    }
    assert(partial > 0);
    assert(probe->created == probe->destroyed);
    *out = ++probe->created;
    return RHI_OK;
}

static rhi_result_t destroy_texture(void *state, rhi_texture_t atlas)
{
    atlas_probe_t *probe = state;
    assert(atlas == probe->created && atlas == probe->destroyed + 1);
    ++probe->destroyed;
    return RHI_OK;
}

/* The atlas bridge only calls these two methods. Use the dispatcher for
 * recording-state checks and inspect the CPU batch before any GPU upload. */
static const rhi_backend_t backend = {
    .abi_version = RHI_BACKEND_ABI_VERSION,
    .create_texture = create_texture,
    .destroy_texture = destroy_texture,
};

static void release_face(rhi_t *device, hue_typeface_t *face)
{
    struct Metrics metrics;
    rhi_t other = {0};
    const rhi_texture_t atlas = face->atlas;
    assert(atlas != 0);
    assert(hue_typeface_dispose(&other, face) == RHI_ERROR_INVALID_ARGUMENT);
    device->recording = RHI_STATE_FRAME;
    assert(hue_typeface_dispose(device, face) == RHI_ERROR_INVALID_STATE);
    device->recording = RHI_STATE_IDLE;
    assert(face->atlas == atlas);
    assert(hue_typeface_dispose(device, face) == RHI_OK);
    assert(hue_typeface_dispose(device, face) == RHI_OK);
    assert(hue_typeface_measure(face, UTF8("A"), 1.0f, &metrics) == RHI_ERROR_INVALID_ARGUMENT);
    hue_typeface_close(face);
}

static void check_layout(rhi_t *device, hue_typeface_t *face)
{
    static hue_draw_batch_t batch;
    const struct Color tint = {0.2f, 0.5f, 0.9f, 0.75f};
    const hue_typeface_glyph_t *question = &face->glyphs['?' - 32];
    const hue_typeface_glyph_t *acute = &face->glyphs[95];
    const hue_typeface_glyph_t *omega = &face->glyphs[96];
    struct Metrics a, v, av, lines;
    uint32_t i;
    assert(face->count == 98 && acute->scalar == 0xe9 && omega->scalar == 0x3a9);
    assert(face->glyphs[97].scalar == 0x10ffff);
    assert(acute->width > 0 && omega->width > 0);
    assert(acute->u0 != omega->u0 || acute->v0 != omega->v0);
    assert(acute->u0 != question->u0 || acute->v0 != question->v0);
    assert(omega->u0 != question->u0 || omega->v0 != question->v0);

    assert(hue_typeface_measure(face, UTF8("A"), 1, &a) == RHI_OK);
    assert(hue_typeface_measure(face, UTF8("V"), 1, &v) == RHI_OK);
    assert(hue_typeface_measure(face, UTF8("AV"), 1, &av) == RHI_OK);
    assert(av.width > a.width && av.width < a.width + v.width);
    assert(hue_typeface_measure(face, UTF8("AV\r\nA"), 2, &lines) == RHI_OK);
    assert(lines.width == 2 * av.width && lines.height == 4 * av.height);
    assert(hue_typeface_measure(face, NULL, 0, 1, &lines) == RHI_OK);
    assert(lines.width == 0 && lines.height == 0);
    assert(hue_typeface_measure(face, UTF8("A"), NAN, &lines) == RHI_ERROR_INVALID_ARGUMENT);

    batch.owner = (uintptr_t)device;
    batch.overlay = batch.geometry = batch.atlas = batch.nearest = 1;
    assert(hue_typeface_draw(&batch, face, UTF8("A"), 0, 0, 1, &tint) == RHI_ERROR_INVALID_STATE);
    assert(hue_draw_begin(&batch, 800, 600) == RHI_OK);
    assert(hue_typeface_draw(&batch, face, UTF8(E_ACUTE OMEGA "\n" E_ACUTE), 8, 9, 1, &tint) == RHI_OK);
    assert(batch.vertex_count == 18);
    assert(batch.vertices[0].uv[0] == acute->u0 && batch.vertices[6].uv[0] == omega->u0);
    assert(batch.vertices[12].clip[0] == batch.vertices[0].clip[0]);
    assert(fabsf(batch.vertices[12].clip[1] - batch.vertices[0].clip[1]
                 - face->line_height * batch.clip_scale_y) < 0.00001f);
    /* Absent in the font, absent in the atlas, and malformed UTF-8. */
    assert(hue_typeface_draw(&batch, face, UTF8(MISSING "\xc3\xa8\xff"), 0, 0, 1, &tint) == RHI_OK);
    assert(batch.vertex_count == 36 && batch.span_count == 1 && batch.spans[0].texture == face->atlas);
    for (i = 18; i < 36; i += 6) {
        assert(batch.vertices[i].uv[0] == question->u0 && batch.vertices[i].uv[1] == question->v0);
        assert(batch.vertices[i].color[3] == tint.alpha);
    }
    batch.vertex_count = HUE_DRAW_MAX_VERTICES - 6;
    assert(hue_typeface_draw(&batch, face, UTF8("AV"), 0, 0, 1, &tint) == RHI_ERROR_LIMIT);
    assert(batch.vertex_count == HUE_DRAW_MAX_VERTICES - 6 && batch.spans[0].count == 36);
}

static void check_byte_loader(rhi_t *device, const char *path, int cff)
{
    uint8_t extras[(512 - 95 + 1) * 2];
    FILE *file = fopen(path, "rb");
    long length;
    uint8_t *bytes;
    uint32_t i;
    int32_t status;
    hue_typeface_t *face;
    atlas_probe_t *probe = device->state;
    assert(file && !fseek(file, 0, SEEK_END));
    length = ftell(file);
    assert(length > 64);
    rewind(file);
    bytes = malloc((size_t)length);
    assert(bytes && fread(bytes, 1, (size_t)length, file) == (size_t)length);
    fclose(file);
    assert(memcmp(bytes, cff ? "OTTO" : "\0\1\0\0", 4) == 0);
    assert(!hue_typeface_load_bytes(device, bytes, 64, 20, NULL, 0, &status) && status < 0);
    assert(!hue_typeface_load_bytes(device, bytes, (uint64_t)length, 129, NULL, 0, &status));
    assert(status == RHI_ERROR_LIMIT);
    probe->fail_create = 1;
    assert(!hue_typeface_load_bytes(device, bytes, (uint64_t)length, 20, NULL, 0, &status));
    assert(status == RHI_ERROR_OUT_OF_MEMORY);
    probe->fail_create = 0;
    for (i = 0; i < sizeof(extras) / 2; ++i) {
        const uint32_t scalar = 0xa0 + i;
        extras[2 * i] = (uint8_t)(0xc0 | (scalar >> 6));
        extras[2 * i + 1] = (uint8_t)(0x80 | (scalar & 63));
    }
    assert(!hue_typeface_load_bytes(device, bytes, (uint64_t)length, 20, extras, sizeof extras, &status));
    assert(status == RHI_ERROR_LIMIT);
    face = hue_typeface_load_bytes(device, bytes, (uint64_t)length, 20, extras, sizeof extras - 2, &status);
    free(bytes);
    assert(status == RHI_OK && face && face->count == 512);
    for (i = 95; i < face->count; ++i) assert(face->glyphs[i].scalar == 0xa0 + i - 95);
    release_face(device, face);
}

int main(int argc, char **argv)
{
    char ttf[MAX_PATH];
    const char *windows = getenv("WINDIR");
    atlas_probe_t probe = {0};
    rhi_t device = {.backend = &backend, .state = &probe};
    int32_t status;
    hue_typeface_t *face;
    int length;
    assert(windows);
    length = snprintf(ttf, sizeof ttf, "%s/Fonts/segoeui.ttf", windows);
    assert(length > 0 && (size_t)length < sizeof ttf);
    assert(!hue_typeface_load(&device, "\xff", 36, NULL, 0, &status));
    assert(status == RHI_ERROR_INVALID_ARGUMENT);
    face = hue_typeface_load(&device, ttf, 36, UTF8(OMEGA E_ACUTE "A\n" MISSING E_ACUTE), &status);
    assert(status == RHI_OK && face);
    check_layout(&device, face);
    release_face(&device, face);
    check_byte_loader(&device, ttf, 0);
    if (argc > 1) {
        face = hue_typeface_load(&device, argv[1], 36, UTF8(E_ACUTE), &status);
        assert(status == RHI_OK && face && face->glyphs['A' - 32].width > 0);
        release_face(&device, face);
        check_byte_loader(&device, argv[1], 1);
        puts("OpenType file and byte loaders passed");
    }
    assert(probe.created == (argc > 1 ? 4u : 2u) && probe.destroyed == probe.created);
    puts("TrueType atlas and layout regression passed");
    return 0;
}
