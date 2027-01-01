/* Build a single immutable RGBA atlas between frames. Only this loader
 * depends on the operating system. The draw path uses plain C99 data. */
#include "hue_typeface_data.h"
#include "hue_font_decode.h"
#include <math.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32) || defined(__APPLE__)
#ifdef _WIN32
#include "hue_dwrite.h"

uint32_t hue_typeface_available(void)
{
    HMODULE module = LoadLibraryExW(L"dwrite.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) return 0;
    const uint32_t ok = GetProcAddress(module, "DWriteCreateFactory") != NULL;
    FreeLibrary(module);
    return ok;
}
#elif defined(__APPLE__)
#include "hue_coretext.h"
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

uint32_t hue_typeface_available(void)
{
    /* Linked public CoreText provider. Font admission remains fallible. */
    return 1;
}
#endif

#define HUE_FONT_FILE_LIMIT (64u * 1024u * 1024u)
#define HUE_ATLAS_HEIGHT_LIMIT 4096u

typedef struct hue_atlas_builder {
    uint32_t x, y, row_height;
    uint32_t width, height;
    uint8_t *rgba;
} hue_atlas_builder_t;

static rhi_result_t hue_typeface_characters(hue_typeface_t *face, const uint8_t *extra, uint64_t size)
{
    const uint8_t *end;
    uint32_t i;
    for (i = 0; i < 95; ++i) face->glyphs[i].scalar = i + 32;
    face->count = 95;
    if (!size) return RHI_OK;
    if (!extra) return RHI_ERROR_INVALID_ARGUMENT;
    if (size > SIZE_MAX) return RHI_ERROR_LIMIT;
#ifdef __APPLE__
    /* Limit repeated extra scalars as well as unique glyphs, before scanning. */
    if (size > 64u * 1024u) return RHI_ERROR_LIMIT;
#endif
    end = extra + (size_t)size;
    while (extra < end) {
        const uint32_t scalar = hue_font_decode(&extra, end);
        uint32_t first = 95;
        uint32_t last = face->count;
        if (scalar < 0xa0) continue;
        while (first < last) {
            const uint32_t mid = first + (last - first) / 2;
            if (face->glyphs[mid].scalar < scalar) first = mid + 1;
            else last = mid;
        }
        if (first < face->count && face->glyphs[first].scalar == scalar) continue;
        if (face->count == HUE_TYPEFACE_MAX_GLYPHS) return RHI_ERROR_LIMIT;
        memmove(&face->glyphs[first + 1], &face->glyphs[first],
                (face->count - first) * sizeof(face->glyphs[0]));
        face->glyphs[first].scalar = scalar;
        ++face->count;
    }
    return RHI_OK;
}

/* Place each glyph on a shelf with a transparent border. Store pixel
 * coordinates until the last shelf determines the final texture height. */
static rhi_result_t hue_atlas_add(hue_atlas_builder_t *atlas, hue_typeface_glyph_t *out,
                                   const hue_raster_glyph_t *glyph)
{
    uint32_t row;
    uint32_t bottom;
    out->advance = glyph->advance;
    if (!glyph->width || !glyph->height) return RHI_OK;
    if (glyph->width + 2 > atlas->width) return RHI_ERROR_LIMIT;
    if (atlas->x + glyph->width + 1 > atlas->width) {
        atlas->y += atlas->row_height + 2;
        atlas->x = 1;
        atlas->row_height = 0;
    }
    bottom = atlas->y + glyph->height + 1;
    if (bottom > HUE_ATLAS_HEIGHT_LIMIT) return RHI_ERROR_LIMIT;
    if (bottom > atlas->height) {
        const size_t stride = (size_t)atlas->width * 4;
        uint32_t height = atlas->height ? atlas->height : 64;
        uint8_t *rgba;
        while (height < bottom) height *= 2;
        rgba = realloc(atlas->rgba, stride * height);
        if (!rgba) return RHI_ERROR_OUT_OF_MEMORY;
        memset(rgba + stride * atlas->height, 0, stride * (height - atlas->height));
        atlas->height = height;
        atlas->rgba = rgba;
    }
    for (row = 0; row < glyph->height; ++row) {
        uint32_t col;
        uint8_t *dst = atlas->rgba + ((atlas->y + row) * atlas->width + atlas->x) * 4;
        for (col = 0; col < glyph->width; ++col) {
            dst[0] = dst[1] = dst[2] = 255;
            dst[3] = glyph->coverage[row * glyph->width + col];
            dst += 4;
        }
    }
    out->left = (float)glyph->left;
    out->top = (float)glyph->top;
    out->width = (float)glyph->width;
    out->height = (float)glyph->height;
    out->u0 = (float)atlas->x;
    out->v0 = (float)atlas->y;
    atlas->x += glyph->width + 2;
    if (atlas->row_height < glyph->height) atlas->row_height = glyph->height;
    return RHI_OK;
}

static rhi_result_t hue_typeface_bake(rhi_t *device, hue_typeface_t *face,
                                      hue_raster_face_t *raster, hue_atlas_builder_t *atlas)
{
    uint16_t indices[HUE_TYPEFACE_MAX_GLYPHS];
    const uint32_t replacement = '?' - 32;
    rhi_texture_desc_t texture;
    rhi_result_t status;
    uint32_t i;
    atlas->width = raster->pixels <= 32.0f ? 512u : raster->pixels <= 64.0f ? 1024u : 2048u;
    atlas->x = atlas->y = 1;
    face->owner = (uintptr_t)device;
    face->ascent = raster->ascent;
    face->line_height = raster->line_height;
    for (i = 0; i < face->count; ++i) {
        hue_raster_glyph_t glyph;
        status = hue_raster_glyph(raster, face->glyphs[i].scalar, &glyph);
        if (status != RHI_OK) return status;
        indices[i] = glyph.index;
        status = hue_atlas_add(atlas, &face->glyphs[i], &glyph);
        if (status != RHI_OK) return status;
    }
    if (!atlas->rgba) return RHI_ERROR_UNSUPPORTED;
    texture.width = atlas->width;
    texture.height = atlas->y + atlas->row_height + 1;
    texture.rgba8 = atlas->rgba;
    for (i = 0; i < face->count; ++i) {
        hue_typeface_glyph_t *glyph = &face->glyphs[i];
        glyph->u1 = (glyph->u0 + glyph->width) / (float)texture.width;
        glyph->v1 = (glyph->v0 + glyph->height) / (float)texture.height;
        glyph->u0 /= (float)texture.width;
        glyph->v0 /= (float)texture.height;
    }
    if (!indices[replacement]) face->glyphs[replacement].advance = raster->pixels * 0.5f;
    for (i = 0; i < face->count; ++i) {
        if (!indices[i] && i != replacement) {
            indices[i] = indices[replacement];
            face->glyphs[i] = (hue_typeface_glyph_t){ .scalar = face->glyphs[i].scalar };
        }
    }
    face->kerning = calloc((size_t)face->count * face->count, sizeof(float));
    if (!face->kerning) return RHI_ERROR_OUT_OF_MEMORY;
    status = hue_raster_kerning(raster, indices, face->count, face->kerning);
    if (status != RHI_OK) return status;
    return device ? rhi_create_texture(device, &texture, &face->atlas) : RHI_OK;
}

void *hue_typeface_load_bytes(void *device, const uint8_t *bytes, uint64_t size, float pixels,
                              const uint8_t *extra, uint64_t extra_size, int32_t *status)
{
    hue_raster_face_t raster = {0};
    hue_atlas_builder_t atlas = {0};
    hue_typeface_t *face;
    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if (!device || !bytes || !size || !isfinite(pixels) || pixels < 1.0f ||
        (extra_size && !extra)) return NULL;
    if (pixels > 128.0f || size > HUE_FONT_FILE_LIMIT) {
        *status = RHI_ERROR_LIMIT;
        return NULL;
    }
    face = calloc(1, sizeof(*face));
    if (!face) {
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    face->refs = 1;
    *status = hue_typeface_characters(face, extra, extra_size);
    if (*status == RHI_OK) *status = hue_raster_open(&raster, bytes, size, pixels);
    if (*status == RHI_OK) *status = hue_typeface_bake(device, face, &raster, &atlas);
    hue_raster_close(&raster);
    free(atlas.rgba);
    if (*status == RHI_OK) return face;
    free(face->kerning);
    free(face);
    return NULL;
}

#ifdef __APPLE__
/* Same full CPU bake without publishing a GPU texture, used by build validators. */
int32_t hue_typeface_validate_bytes(const uint8_t *bytes, uint64_t size, float pixels,
                                     const uint8_t *extra, uint64_t extra_size)
{
    hue_raster_face_t raster = {0};
    hue_atlas_builder_t atlas = {0};
    if (!bytes || !size || !isfinite(pixels) || pixels < 1 ||
        (extra_size && !extra)) return RHI_ERROR_INVALID_ARGUMENT;
    if (pixels > 128 || size > HUE_FONT_FILE_LIMIT) return RHI_ERROR_LIMIT;
    hue_typeface_t *face = calloc(1, sizeof(*face));
    if (!face) return RHI_ERROR_OUT_OF_MEMORY;
    rhi_result_t result = hue_typeface_characters(face, extra, extra_size);
    if (result == RHI_OK) result = hue_raster_open(&raster, bytes, size, pixels);
    if (result == RHI_OK) result = hue_typeface_bake(NULL, face, &raster, &atlas);
    hue_raster_close(&raster);free(atlas.rgba);free(face->kerning);free(face);
    return result;
}
#endif
#ifdef _WIN32
void *hue_typeface_load(void *device, const char *path, float pixels,
                        const uint8_t *extra, uint64_t extra_size, int32_t *status)
{
    WCHAR *wide;
    int count;
    HANDLE file;
    LARGE_INTEGER size;
    DWORD got = 0;
    uint8_t *bytes;
    void *face = NULL;
    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if (!device || !path || !*path) return NULL;
    count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!count) return NULL;
    wide = malloc((size_t)count * sizeof(*wide));
    if (!wide) {
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, count)) {
        free(wide);
        return NULL;
    }
    file = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                       FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN, NULL);
    free(wide);
    if (file == INVALID_HANDLE_VALUE) return NULL;
    if (GetFileType(file) != FILE_TYPE_DISK || !GetFileSizeEx(file, &size) || size.QuadPart <= 0) {
        CloseHandle(file);
        return NULL;
    }
    if (size.QuadPart > HUE_FONT_FILE_LIMIT) {
        *status = RHI_ERROR_LIMIT;
        CloseHandle(file);
        return NULL;
    }
    bytes = malloc((size_t)size.QuadPart);
    if (!bytes) {
        *status = RHI_ERROR_OUT_OF_MEMORY;
    } else if (ReadFile(file, bytes, (DWORD)size.QuadPart, &got, NULL) && got == size.QuadPart) {
        face = hue_typeface_load_bytes(device, bytes, got, pixels, extra, extra_size, status);
    }
    free(bytes);
    CloseHandle(file);
    return face;
}
#elif defined(__APPLE__)
void *hue_typeface_load(void *device, const char *path, float pixels,
                        const uint8_t *extra, uint64_t extra_size, int32_t *status)
{
    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if (!device || !path || !*path) return NULL;
    /* Open first and inspect that descriptor. Nonregular endpoints cannot
       block while opening; no separate pathname stat/read race. */
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return NULL;
    struct stat st;
    if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size <= 0) {
        close(fd); return NULL;
    }
    if ((uint64_t)st.st_size > HUE_FONT_FILE_LIMIT) {
        *status = RHI_ERROR_LIMIT; close(fd); return NULL;
    }
    size_t size = (size_t)st.st_size, offset = 0;
    uint8_t *bytes = malloc(size);
    if (!bytes) { *status = RHI_ERROR_OUT_OF_MEMORY; close(fd); return NULL; }
    while (offset < size) {
        ssize_t got = read(fd, bytes + offset, size - offset);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) break;
        offset += (size_t)got;
    }
    uint8_t tail;
    ssize_t got;
    do { got = read(fd, &tail, 1); } while (got < 0 && errno == EINTR);
    close(fd);
    void *face = offset == size && got == 0
        ? hue_typeface_load_bytes(device, bytes, size, pixels, extra, extra_size, status)
        : NULL;
    free(bytes);
    return face;
}
#endif
#endif
