/* Prepared complex-script text. Uniscribe shapes once into a memory DIB;
 * the resulting RGBA texture is reused by ordinary sprite batching. */
#include "hue_text_shape.h"
#include "hue_font_decode.h"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <usp10.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

struct Color;
extern int32_t hue_draw_sprite(void *, uint32_t, float, float, float, float,
                               const struct Color *);

typedef HDC (WINAPI *hue_create_compatible_dc_fn)(HDC);
typedef BOOL (WINAPI *hue_delete_dc_fn)(HDC);
typedef HBITMAP (WINAPI *hue_create_dib_section_fn)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *hue_select_object_fn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *hue_delete_object_fn)(HGDIOBJ);
typedef HFONT (WINAPI *hue_create_font_fn)(int, int, int, int, int, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, LPCWSTR);
typedef int (WINAPI *hue_set_bk_mode_fn)(HDC, int);
typedef COLORREF (WINAPI *hue_set_text_color_fn)(HDC, COLORREF);
typedef HRESULT (WINAPI *hue_script_analyse_fn)(HDC, const void *, int, int, int, DWORD, int,
                                                 SCRIPT_CONTROL *, SCRIPT_STATE *, const int *,
                                                 SCRIPT_TABDEF *, const BYTE *, SCRIPT_STRING_ANALYSIS *);
typedef HRESULT (WINAPI *hue_script_out_fn)(SCRIPT_STRING_ANALYSIS, int, int, UINT, const RECT *,
                                            int, int, WINBOOL);
typedef const SIZE *(WINAPI *hue_script_size_fn)(SCRIPT_STRING_ANALYSIS);
typedef HRESULT (WINAPI *hue_script_free_fn)(SCRIPT_STRING_ANALYSIS *);

typedef struct hue_shape_api {
    HMODULE gdi;
    HMODULE usp;
    hue_create_compatible_dc_fn create_dc;
    hue_delete_dc_fn delete_dc;
    hue_create_dib_section_fn create_dib;
    hue_select_object_fn select;
    hue_delete_object_fn delete_object;
    hue_create_font_fn create_font;
    hue_set_bk_mode_fn set_bk;
    hue_set_text_color_fn set_color;
    hue_script_analyse_fn analyse;
    hue_script_out_fn out;
    hue_script_size_fn size;
    hue_script_free_fn free_string;
} hue_shape_api_t;

static void hue_shape_api_close(hue_shape_api_t *api);

static FARPROC hue_shape_proc(HMODULE module, const char *name)
{
    return module ? GetProcAddress(module, name) : NULL;
}

static rhi_result_t hue_shape_api_open(hue_shape_api_t *api)
{
    *api = (hue_shape_api_t){0};
    api->gdi = LoadLibraryExW(L"gdi32.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    api->usp = LoadLibraryExW(L"usp10.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!api->gdi || !api->usp) return RHI_ERROR_UNSUPPORTED;
#define HUE_SHAPE_LOAD(field, module, name) do { \
    FARPROC proc = hue_shape_proc(api->module, name); \
    memcpy(&api->field, &proc, sizeof(api->field)); \
} while (0)
    HUE_SHAPE_LOAD(create_dc, gdi, "CreateCompatibleDC");
    HUE_SHAPE_LOAD(delete_dc, gdi, "DeleteDC");
    HUE_SHAPE_LOAD(create_dib, gdi, "CreateDIBSection");
    HUE_SHAPE_LOAD(select, gdi, "SelectObject");
    HUE_SHAPE_LOAD(delete_object, gdi, "DeleteObject");
    HUE_SHAPE_LOAD(create_font, gdi, "CreateFontW");
    HUE_SHAPE_LOAD(set_bk, gdi, "SetBkMode");
    HUE_SHAPE_LOAD(set_color, gdi, "SetTextColor");
    HUE_SHAPE_LOAD(analyse, usp, "ScriptStringAnalyse");
    HUE_SHAPE_LOAD(out, usp, "ScriptStringOut");
    HUE_SHAPE_LOAD(size, usp, "ScriptString_pSize");
    HUE_SHAPE_LOAD(free_string, usp, "ScriptStringFree");
#undef HUE_SHAPE_LOAD
    if (!api->create_dc || !api->delete_dc || !api->create_dib || !api->select ||
        !api->delete_object || !api->create_font || !api->set_bk || !api->set_color ||
        !api->analyse || !api->out || !api->size || !api->free_string)
    {
        hue_shape_api_close(api);
        return RHI_ERROR_UNSUPPORTED;
    }
    return RHI_OK;
}

static void hue_shape_api_close(hue_shape_api_t *api)
{
    if (api->usp) FreeLibrary(api->usp);
    if (api->gdi) FreeLibrary(api->gdi);
    *api = (hue_shape_api_t){0};
}

static rhi_result_t hue_shape_utf16(const uint8_t *bytes, uint64_t size,
                                    WCHAR **out, int *out_count)
{
    const uint8_t *cursor = bytes;
    const uint8_t *end;
    uint32_t scalar;
    int count = 0;
    WCHAR *wide;
    if (!bytes || !size || size > HUE_TEXT_SHAPE_MAX_BYTES) return RHI_ERROR_INVALID_ARGUMENT;
    end = bytes + (size_t)size;
    wide = malloc(((size_t)size + 1u) * sizeof(*wide));
    if (!wide) return RHI_ERROR_OUT_OF_MEMORY;
    while (cursor < end) {
        scalar = hue_font_decode(&cursor, end);
        if (scalar == '\r' || scalar == '\n') {
            free(wide);
            return RHI_ERROR_UNSUPPORTED;
        }
        if (scalar <= 0xffffu) {
            wide[count++] = (WCHAR)scalar;
        } else if (scalar <= 0x10ffffu) {
            scalar -= 0x10000u;
            wide[count++] = (WCHAR)(0xd800u + (scalar >> 10));
            wide[count++] = (WCHAR)(0xdc00u + (scalar & 0x3ffu));
        }
        if (count > 32768) {
            free(wide);
            return RHI_ERROR_LIMIT;
        }
    }
    wide[count] = 0;
    *out = wide;
    *out_count = count;
    return count ? RHI_OK : RHI_ERROR_INVALID_ARGUMENT;
}

static rhi_result_t hue_shape_family(const uint8_t *bytes, uint64_t size,
                                     WCHAR **out, int *out_count)
{
    int count;
    WCHAR *wide;
    if (!bytes || !size || size > 1024u) return RHI_ERROR_INVALID_ARGUMENT;
    count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (LPCCH)bytes,
                                (int)size, NULL, 0);
    if (count <= 0) return RHI_ERROR_INVALID_ARGUMENT;
    wide = malloc(((size_t)count + 1u) * sizeof(*wide));
    if (!wide) return RHI_ERROR_OUT_OF_MEMORY;
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (LPCCH)bytes,
                             (int)size, wide, count)) {
        free(wide);
        return RHI_ERROR_INVALID_ARGUMENT;
    }
    wide[count] = 0;
    *out = wide;
    *out_count = count;
    return RHI_OK;
}

static rhi_result_t hue_shape_render(
    const uint8_t *family_bytes, uint64_t family_size, const uint8_t *text_bytes,
    uint64_t text_size, float pixels, uint8_t **out_rgba, uint32_t *out_width,
    uint32_t *out_height, float *out_advance)
{
    hue_shape_api_t api;
    WCHAR *family = NULL, *text = NULL;
    int family_count = 0, text_count = 0;
    HDC dc = NULL;
    HFONT font = NULL;
    HGDIOBJ old_font = NULL, old_bitmap = NULL;
    HBITMAP bitmap = NULL;
    void *bits = NULL;
    SCRIPT_STRING_ANALYSIS analysis = NULL;
    const SIZE *extent;
    BITMAPINFO info = {0};
    uint8_t *rgba = NULL;
    size_t area;
    uint32_t x, y;
    HRESULT hr;
    rhi_result_t result;

    if (!isfinite(pixels) || pixels < 1.0f || pixels > 256.0f)
        return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_shape_api_open(&api);
    if (result != RHI_OK) return result;
    result = hue_shape_family(family_bytes, family_size, &family, &family_count);
    if (result == RHI_OK) result = hue_shape_utf16(text_bytes, text_size, &text, &text_count);
    if (result != RHI_OK) goto cleanup;

    dc = api.create_dc(NULL);
    if (!dc) { result = RHI_ERROR_BACKEND; goto cleanup; }
    font = api.create_font(-(int)pixels, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                           DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                           ANTIALIASED_QUALITY, DEFAULT_PITCH | FF_DONTCARE, family);
    if (!font) { result = RHI_ERROR_BACKEND; goto cleanup; }
    old_font = api.select(dc, font);
    api.set_bk(dc, TRANSPARENT);
    api.set_color(dc, RGB(255, 255, 255));

    hr = api.analyse(dc, text, text_count, text_count * 3 + 16, DEFAULT_CHARSET,
                     SSA_FALLBACK | SSA_GLYPHS | SSA_LINK, 0, NULL, NULL, NULL, NULL, NULL, &analysis);
    if (FAILED(hr)) { result = RHI_ERROR_BACKEND; goto cleanup; }
    extent = api.size(analysis);
    if (!extent || extent->cx <= 0 || extent->cy <= 0 ||
        extent->cx > 8190 || extent->cy > 2048) {
        result = RHI_ERROR_LIMIT;
        goto cleanup;
    }
    info.bmiHeader.biSize = sizeof(info.bmiHeader);
    info.bmiHeader.biWidth = extent->cx + 2;
    info.bmiHeader.biHeight = -(extent->cy + 2);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    bitmap = api.create_dib(NULL, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    if (!bitmap || !bits) { result = RHI_ERROR_OUT_OF_MEMORY; goto cleanup; }
    old_bitmap = api.select(dc, bitmap);
    memset(bits, 0, (size_t)(extent->cx + 2) * (size_t)(extent->cy + 2) * 4u);
    if (analysis) {
        api.free_string(&analysis);
        analysis = NULL;
    }
    hr = api.analyse(dc, text, text_count, text_count * 3 + 16, DEFAULT_CHARSET,
                     SSA_FALLBACK | SSA_GLYPHS | SSA_LINK, 0, NULL, NULL, NULL, NULL, NULL, &analysis);
    if (FAILED(hr)) { result = RHI_ERROR_BACKEND; goto cleanup; }
    hr = api.out(analysis, 1, 1, 0, NULL, 0, -1, FALSE);
    if (FAILED(hr)) { result = RHI_ERROR_BACKEND; goto cleanup; }

    area = (size_t)(extent->cx + 2) * (size_t)(extent->cy + 2);
    rgba = malloc(area * 4u);
    if (!rgba) { result = RHI_ERROR_OUT_OF_MEMORY; goto cleanup; }
    for (y = 0; y < (uint32_t)extent->cy + 2u; ++y) {
        const uint8_t *src = (const uint8_t *)bits + (size_t)y * (size_t)(extent->cx + 2) * 4u;
        for (x = 0; x < (uint32_t)extent->cx + 2u; ++x) {
            const uint8_t b = src[x * 4u + 0u];
            const uint8_t g = src[x * 4u + 1u];
            const uint8_t r = src[x * 4u + 2u];
            const uint8_t a = r > g ? (r > b ? r : b) : (g > b ? g : b);
            rgba[((size_t)y * (size_t)(extent->cx + 2) + x) * 4u + 0u] = 255u;
            rgba[((size_t)y * (size_t)(extent->cx + 2) + x) * 4u + 1u] = 255u;
            rgba[((size_t)y * (size_t)(extent->cx + 2) + x) * 4u + 2u] = 255u;
            rgba[((size_t)y * (size_t)(extent->cx + 2) + x) * 4u + 3u] = a;
        }
    }
    *out_rgba = rgba;
    *out_width = (uint32_t)extent->cx + 2u;
    *out_height = (uint32_t)extent->cy + 2u;
    *out_advance = (float)extent->cx;
    rgba = NULL;
    result = RHI_OK;
cleanup:
    if (analysis) api.free_string(&analysis);
    if (old_bitmap) api.select(dc, old_bitmap);
    if (bitmap) api.delete_object(bitmap);
    if (old_font) api.select(dc, old_font);
    if (font) api.delete_object(font);
    if (dc) api.delete_dc(dc);
    free(family);
    free(text);
    free(rgba);
    hue_shape_api_close(&api);
    return result;
}

void *hue_text_shape_prepare(void *device, const uint8_t *family, uint64_t family_size,
                             const uint8_t *bytes, uint64_t size, float pixels, int32_t *status)
{
    hue_text_shape_t *shape;
    rhi_texture_desc_t texture;
    uint8_t *rgba = NULL;
    uint32_t width = 0, height = 0;
    float advance = 0.0f;
    rhi_result_t result;
    if (!status) return NULL;
    *status = RHI_ERROR_INVALID_ARGUMENT;
    if (!device || !family || !family_size || !bytes || !size) return NULL;
    result = hue_shape_render(family, family_size, bytes, size, pixels,
                              &rgba, &width, &height, &advance);
    if (result != RHI_OK) { *status = result; return NULL; }
    shape = calloc(1, sizeof(*shape));
    if (!shape) {
        free(rgba);
        *status = RHI_ERROR_OUT_OF_MEMORY;
        return NULL;
    }
    shape->owner = (uintptr_t)device;
    shape->refs = 1;
    texture.width = width;
    texture.height = height;
    texture.rgba8 = rgba;
    result = rhi_create_texture(device, &texture, &shape->texture);
    free(rgba);
    if (result != RHI_OK) {
        free(shape);
        *status = result;
        return NULL;
    }
    shape->width = width;
    shape->height = height;
    shape->advance = advance;
    *status = RHI_OK;
    return shape;
}

int32_t hue_text_shape_dispose(void *device, void *opaque)
{
    hue_text_shape_t *shape = opaque;
    rhi_result_t result;
    if (!device || !shape || shape->owner != (uintptr_t)device)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (shape->refs > 1u) return RHI_ERROR_INVALID_STATE;
    if (!shape->texture) return RHI_OK;
    result = rhi_destroy_texture(device, shape->texture);
    if (result == RHI_OK) shape->texture = 0;
    return result;
}

void hue_text_shape_close(void *opaque)
{
    hue_text_shape_t *shape = opaque;
    if (!shape || !shape->refs) return;
    --shape->refs;
    if (!shape->refs) free(shape);
}

int32_t hue_text_draw_shaped(void *batch, void *opaque, float x, float y,
                             float scale, const struct Color *color)
{
    hue_text_shape_t *shape = opaque;
    if (!batch || !shape || !shape->texture || !color || !isfinite(x) || !isfinite(y) ||
        !(scale > 0.0f) || !isfinite(scale))
        return RHI_ERROR_INVALID_ARGUMENT;
    return hue_draw_sprite(batch, shape->texture, x, y,
                           (float)shape->width * scale, (float)shape->height * scale, color);
}

#else
#include "hue_text_shape.h"
void *hue_text_shape_prepare(void *device, const uint8_t *family, uint64_t family_size,
                             const uint8_t *bytes, uint64_t size, float pixels, int32_t *status)
{
    (void)device; (void)family; (void)family_size; (void)bytes; (void)size; (void)pixels;
    if (status) *status = RHI_ERROR_UNSUPPORTED;
    return NULL;
}
int32_t hue_text_shape_dispose(void *device, void *shape)
{
    (void)device; (void)shape;
    return RHI_ERROR_UNSUPPORTED;
}
void hue_text_shape_close(void *shape) { (void)shape; }
int32_t hue_text_draw_shaped(void *batch, void *shape, float x, float y,
                             float scale, const struct Color *color)
{
    (void)batch; (void)shape; (void)x; (void)y; (void)scale; (void)color;
    return RHI_ERROR_UNSUPPORTED;
}
#endif

