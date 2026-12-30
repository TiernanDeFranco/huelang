/* Offline Hue font baker.
 *
 * Usage: bake_font input.ttf output.huf 42 [extra-utf8.txt]
 * The first 95 printable ASCII glyphs are always included. The optional text
 * adds unique UTF-8 scalars. Runtime loading never opens the source font.
 */
#define HUE_BAKED_FONT_TOOL 1
#include "../../std/src/render/native/hue_baked_font.c"

#include <stdio.h>

#define HUE_BAKE_FILE_LIMIT (64u * 1024u * 1024u)

static int write_u32(FILE *file, uint32_t value)
{
    uint8_t bytes[4];
    bytes[0] = (uint8_t)value;
    bytes[1] = (uint8_t)(value >> 8);
    bytes[2] = (uint8_t)(value >> 16);
    bytes[3] = (uint8_t)(value >> 24);
    return fwrite(bytes, 1, sizeof bytes, file) == sizeof bytes;
}

static uint32_t float_bits(float value)
{
    uint32_t bits;
    memcpy(&bits, &value, sizeof bits);
    return bits;
}

static int write_f32(FILE *file, float value)
{
    return write_u32(file, float_bits(value));
}

static int write_result(FILE *file, const hue_bake_result_t *result)
{
    uint64_t kerning_bytes = (uint64_t)result->count * result->count * 4u;
    uint64_t pixels_bytes = (uint64_t)result->width * result->height * 4u;
    uint64_t total = HUE_BAKED_FONT_HEADER_BYTES +
        (uint64_t)result->count * HUE_BAKED_FONT_GLYPH_BYTES + kerning_bytes + pixels_bytes;
    uint32_t i;
    if (total > UINT32_MAX || !result->rgba || !result->kerning) return 0;
    if (fputc(HUE_BAKED_FONT_MAGIC_0, file) == EOF || fputc(HUE_BAKED_FONT_MAGIC_1, file) == EOF ||
        fputc(HUE_BAKED_FONT_MAGIC_2, file) == EOF || fputc(HUE_BAKED_FONT_MAGIC_3, file) == EOF)
        return 0;
    if (!write_u32(file, HUE_BAKED_FONT_VERSION) || !write_u32(file, HUE_BAKED_FONT_HEADER_BYTES) ||
        !write_u32(file, result->width) || !write_u32(file, result->height) ||
        !write_u32(file, result->count) || !write_u32(file, HUE_BAKED_FONT_GLYPH_BYTES) ||
        !write_u32(file, result->count * result->count) || !write_u32(file, (uint32_t)kerning_bytes) ||
        !write_u32(file, (uint32_t)pixels_bytes) || !write_f32(file, result->ascent) ||
        !write_f32(file, result->line_height) || !write_u32(file, (uint32_t)total)) return 0;
    for (i = 0; i < result->count; ++i) {
        const hue_typeface_glyph_t *glyph = &result->glyphs[i];
        if (!write_u32(file, glyph->scalar) || !write_f32(file, glyph->left) ||
            !write_f32(file, glyph->top) || !write_f32(file, glyph->width) ||
            !write_f32(file, glyph->height) || !write_f32(file, glyph->advance) ||
            !write_f32(file, glyph->u0) || !write_f32(file, glyph->v0) ||
            !write_f32(file, glyph->u1) || !write_f32(file, glyph->v1)) return 0;
    }
    for (i = 0; i < result->count * result->count; ++i)
        if (!write_f32(file, result->kerning[i])) return 0;
    return fwrite(result->rgba, 1, (size_t)pixels_bytes, file) == (size_t)pixels_bytes;
}

static int read_file(const char *path, uint8_t **out_bytes, uint64_t *out_size)
{
    FILE *file = fopen(path, "rb");
    long length;
    uint8_t *bytes;
    if (!file || fseek(file, 0, SEEK_END) != 0) {
        if (file) fclose(file);
        return 0;
    }
    length = ftell(file);
    if (length <= 0 || (uint64_t)length > HUE_BAKE_FILE_LIMIT || fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return 0;
    }
    bytes = malloc((size_t)length);
    if (!bytes || fread(bytes, 1, (size_t)length, file) != (size_t)length) {
        free(bytes);
        fclose(file);
        return 0;
    }
    fclose(file);
    *out_bytes = bytes;
    *out_size = (uint64_t)length;
    return 1;
}

int main(int argc, char **argv)
{
    uint8_t *font_bytes = NULL;
    uint8_t *extra = NULL;
    uint64_t font_size = 0;
    uint64_t extra_file_size = 0;
    size_t extra_size = 0;
    char *end;
    float pixels;
    hue_bake_result_t result;
    FILE *output;
    int ok;
    uint32_t glyph_count;
    if (argc < 4 || argc > 5) {
        fprintf(stderr, "usage: bake_font INPUT.ttf OUTPUT.huf PIXELS [UTF8_EXTRA]\n");
        return 2;
    }
    pixels = strtof(argv[3], &end);
    if (*argv[3] == '\0' || *end != '\0' || !isfinite(pixels) || pixels < 1.0f || pixels > 128.0f) {
        fprintf(stderr, "invalid pixel size\n");
        return 2;
    }
    if (!read_file(argv[1], &font_bytes, &font_size)) {
        fprintf(stderr, "cannot read font file\n");
        return 3;
    }
    if (argc == 5 && !read_file(argv[4], &extra, &extra_file_size)) {
        free(font_bytes);
        fprintf(stderr, "cannot read UTF-8 extra file\n");
        return 3;
    }
    if (argc == 5) extra_size = (size_t)extra_file_size;
    ok = hue_baked_font_build(font_bytes, font_size, pixels, extra, extra_size, &result) == RHI_OK;
    free(font_bytes);
    free(extra);
    if (!ok) {
        fprintf(stderr, "font rasterization failed\n");
        return 4;
    }
    output = fopen(argv[2], "wb");
    if (!output) {
        hue_baked_font_free_result(&result);
        fprintf(stderr, "cannot create output file\n");
        return 5;
    }
    glyph_count = result.count;
    ok = write_result(output, &result);
    if (fclose(output) != 0) ok = 0;
    hue_baked_font_free_result(&result);
    if (!ok) {
        fprintf(stderr, "cannot write output file\n");
        return 6;
    }
    printf("baked %u glyphs at %.0fpx\n", glyph_count, pixels);
    return 0;
}
