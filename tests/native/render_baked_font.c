/* Runtime test for pointer-free offline font atlases.
 *
 *   render_baked_font segoeui.huf frank.huf
 */
#ifdef NDEBUG
#error "This test requires assertions enabled."
#endif
#define RHI_IMPLEMENTATION
#include "../../std/src/render/native/hue_draw.c"
#include "../../std/src/render/native/hue_baked_font.c"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct atlas_probe {
    uint32_t created, destroyed;
} atlas_probe_t;

static rhi_result_t create_texture(void *state, const rhi_texture_desc_t *desc,
                                   rhi_texture_t *out)
{
    atlas_probe_t *probe = state;
    const uint8_t *pixels = desc->rgba8;
    size_t count = (size_t)desc->width * desc->height;
    size_t i;
    assert(desc->width && desc->height && pixels);
    for (i = 0; i < count; ++i, pixels += 4) {
        if (pixels[3]) assert(pixels[0] == 255 && pixels[1] == 255 && pixels[2] == 255);
    }
    *out = ++probe->created;
    return RHI_OK;
}

static rhi_result_t destroy_texture(void *state, rhi_texture_t texture)
{
    atlas_probe_t *probe = state;
    assert(texture == probe->destroyed + 1 && texture <= probe->created);
    ++probe->destroyed;
    return RHI_OK;
}

static const rhi_backend_t backend = {
    .abi_version = RHI_BACKEND_ABI_VERSION,
    .create_texture = create_texture,
    .destroy_texture = destroy_texture,
};

static uint8_t *read_bytes(const char *path, size_t *size)
{
    FILE *file = fopen(path, "rb");
    long length;
    uint8_t *bytes;
    assert(file && fseek(file, 0, SEEK_END) == 0);
    length = ftell(file);
    assert(length > 0 && fseek(file, 0, SEEK_SET) == 0);
    bytes = malloc((size_t)length);
    assert(bytes && fread(bytes, 1, (size_t)length, file) == (size_t)length);
    fclose(file);
    *size = (size_t)length;
    return bytes;
}

static void check_font(rhi_t *device, const char *path, uint32_t expected_scalar)
{
    size_t size;
    uint8_t *bytes = read_bytes(path, &size);
    int32_t status;
    hue_typeface_t *face = hue_baked_font_load(device, bytes, size, &status);
    struct Metrics metrics;
    assert(face && status == RHI_OK && face->count == 97u);
    assert(face->glyphs[95].scalar == 0xe9u);
    assert(face->glyphs[96].scalar == expected_scalar);
    assert(hue_baked_font_measure(face, (const uint8_t *)"Café 4,20 €",
                                  sizeof("Café 4,20 €") - 1u, 11.0f, &metrics) == RHI_OK);
    assert(metrics.width > 20.0f && metrics.height > 0.0f);
    assert(hue_baked_font_dispose(device, face) == RHI_OK);
    hue_baked_font_close(face);
    free(bytes);
}

static void check_rejection(rhi_t *device, const char *path)
{
    size_t size;
    uint8_t *bytes = read_bytes(path, &size);
    int32_t status;
    assert(size > HUE_BAKED_FONT_HEADER_BYTES);
    bytes[0] = 'X';
    assert(!hue_baked_font_load(device, bytes, size, &status));
    assert(status == RHI_ERROR_INVALID_ARGUMENT);
    free(bytes);

    bytes = read_bytes(path, &size);
    bytes[48] = 51;
    bytes[49] = bytes[50] = bytes[51] = 0;
    assert(!hue_baked_font_load(device, bytes, size, &status));
    assert(status == RHI_ERROR_INVALID_ARGUMENT);
    free(bytes);
}

int main(int argc, char **argv)
{
    atlas_probe_t probe = {0};
    rhi_t device = {.backend = &backend, .state = &probe};
    assert(argc == 3);
    check_font(&device, argv[1], 0x20acu);
    check_font(&device, argv[2], 0x20acu);
    check_rejection(&device, argv[1]);
    assert(probe.created == 2u && probe.destroyed == 2u);
    puts("offline TTF and OTF atlas loading passed");
    return 0;
}
