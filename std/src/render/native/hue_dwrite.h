/* Windows rasterizer used while baking the atlas. No DirectWrite objects
 * survive the bake and the renderer never needs to link an import library. */
#ifndef HUE_RENDER_DWRITE_H
#define HUE_RENDER_DWRITE_H

#ifndef COBJMACROS
#define COBJMACROS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <dwrite_3.h>

typedef struct hue_raster_face {
    HMODULE library;
    IDWriteFactory5 *factory;
    IDWriteInMemoryFontFileLoader *loader;
    int registered;
    IDWriteFontFile *file;
    IDWriteFontFace *font;
    uint8_t *coverage;
    uint32_t capacity;
    float pixels;
    float scale;
    float ascent;
    float line_height;
} hue_raster_face_t;

typedef struct hue_raster_glyph {
    uint16_t index;
    int32_t left, top;
    uint32_t width, height;
    float advance;
    const uint8_t *coverage;
} hue_raster_glyph_t;

static rhi_result_t hue_raster_error(HRESULT hr)
{
    if (hr == E_OUTOFMEMORY) return RHI_ERROR_OUT_OF_MEMORY;
    if (hr == E_INVALIDARG || hr == DWRITE_E_FILEFORMAT) return RHI_ERROR_INVALID_ARGUMENT;
    if (hr == E_NOINTERFACE || hr == DWRITE_E_UNSUPPORTEDOPERATION) return RHI_ERROR_UNSUPPORTED;
    return RHI_ERROR_BACKEND;
}

/* Valid after any partial open, including a failed loader registration. */
static void hue_raster_close(hue_raster_face_t *face)
{
    free(face->coverage);
    if (face->font) IDWriteFontFace_Release(face->font);
    if (face->file) IDWriteFontFile_Release(face->file);
    if (face->registered) {
        IDWriteFactory5_UnregisterFontFileLoader(face->factory, (IDWriteFontFileLoader *)face->loader);
    }
    if (face->loader) IDWriteInMemoryFontFileLoader_Release(face->loader);
    if (face->factory) IDWriteFactory5_Release(face->factory);
    if (face->library) FreeLibrary(face->library);
    *face = (hue_raster_face_t){0};
}

static rhi_result_t hue_raster_open(hue_raster_face_t *face, const uint8_t *bytes,
                                    uint64_t size, float pixels)
{
    static const IID factory5_id = {
        0x958db99a, 0xbe2a, 0x4f09, {0xaf, 0x7d, 0x65, 0x18, 0x98, 0x03, 0xd1, 0xd3}
    };
    HRESULT (WINAPI *create_factory)(DWRITE_FACTORY_TYPE, REFIID, IUnknown **);
    FARPROC entry;
    IUnknown *factory = NULL;
    BOOL supported = FALSE;
    DWRITE_FONT_FILE_TYPE file_type;
    DWRITE_FONT_FACE_TYPE face_type;
    DWRITE_FONT_METRICS metrics;
    UINT32 face_count = 0;
    HRESULT hr;

    *face = (hue_raster_face_t){0};
    if (!bytes || !size || !(pixels > 0.0f) || !isfinite(pixels)) return RHI_ERROR_INVALID_ARGUMENT;
    if (size > UINT32_MAX) return RHI_ERROR_LIMIT;
    face->library = LoadLibraryExW(L"dwrite.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!face->library) return RHI_ERROR_UNSUPPORTED;
    entry = GetProcAddress(face->library, "DWriteCreateFactory");
    if (!entry) return RHI_ERROR_UNSUPPORTED;
    memcpy(&create_factory, &entry, sizeof(create_factory));
    hr = create_factory(DWRITE_FACTORY_TYPE_ISOLATED, &factory5_id, &factory);
    if (FAILED(hr)) return hue_raster_error(hr);
    face->factory = (IDWriteFactory5 *)factory;
    hr = IDWriteFactory5_CreateInMemoryFontFileLoader(face->factory, &face->loader);
    if (FAILED(hr)) return hue_raster_error(hr);
    hr = IDWriteFactory5_RegisterFontFileLoader(face->factory, (IDWriteFontFileLoader *)face->loader);
    if (FAILED(hr)) return hue_raster_error(hr);
    face->registered = 1;

    /* A null owner asks DirectWrite to copy the data for the loader lifetime. */
    hr = IDWriteInMemoryFontFileLoader_CreateInMemoryFontFileReference(
        face->loader, (IDWriteFactory *)face->factory, bytes, (UINT32)size, NULL, &face->file);
    if (FAILED(hr)) return hue_raster_error(hr);
    hr = IDWriteFontFile_Analyze(face->file, &supported, &file_type, &face_type, &face_count);
    if (FAILED(hr)) return hue_raster_error(hr);
    if (!supported || !face_count ||
        (face_type != DWRITE_FONT_FACE_TYPE_TRUETYPE && face_type != DWRITE_FONT_FACE_TYPE_CFF))
        return RHI_ERROR_UNSUPPORTED;
    hr = IDWriteFactory5_CreateFontFace(face->factory, face_type, 1, &face->file, 0,
                                      DWRITE_FONT_SIMULATIONS_NONE, &face->font);
    if (FAILED(hr)) return hue_raster_error(hr);
    IDWriteFontFace_GetMetrics(face->font, &metrics);
    if (!metrics.designUnitsPerEm) return RHI_ERROR_INVALID_ARGUMENT;
    face->pixels = pixels;
    face->scale = pixels / (float)metrics.designUnitsPerEm;
    face->ascent = (float)metrics.ascent * face->scale;
    face->line_height = (float)(metrics.ascent + metrics.descent + metrics.lineGap) * face->scale;
    if (!(face->line_height > 0.0f) || !isfinite(face->line_height) || !isfinite(face->ascent))
        return RHI_ERROR_INVALID_ARGUMENT;
    return RHI_OK;
}

static rhi_result_t hue_raster_coverage(hue_raster_face_t *face, IDWriteGlyphRunAnalysis *analysis,
                                        hue_raster_glyph_t *glyph)
{
    RECT bounds;
    int64_t width, height;
    uint32_t area;
    HRESULT hr;
    /* With grayscale antialiasing, the 1x1 texture holds eight-bit coverage. */
    hr = IDWriteGlyphRunAnalysis_GetAlphaTextureBounds(analysis, DWRITE_TEXTURE_ALIASED_1x1, &bounds);
    if (FAILED(hr)) return hue_raster_error(hr);
    width = (int64_t)bounds.right - bounds.left;
    height = (int64_t)bounds.bottom - bounds.top;
    if (width < 0 || height < 0) return RHI_ERROR_INVALID_ARGUMENT;
    if (!width || !height) return RHI_OK;
    if (width > 4096 || height > 4096) return RHI_ERROR_LIMIT;
    area = (uint32_t)(width * height);
    if (area > face->capacity) {
        uint8_t *data = realloc(face->coverage, area);
        if (!data) return RHI_ERROR_OUT_OF_MEMORY;
        face->coverage = data;
        face->capacity = area;
    }
    hr = IDWriteGlyphRunAnalysis_CreateAlphaTexture(analysis, DWRITE_TEXTURE_ALIASED_1x1,
                                                   &bounds, face->coverage, area);
    if (FAILED(hr)) return hue_raster_error(hr);
    glyph->left = (int32_t)bounds.left;
    glyph->top = (int32_t)bounds.top;
    glyph->width = (uint32_t)width;
    glyph->height = (uint32_t)height;
    glyph->coverage = face->coverage;
    return RHI_OK;
}

static rhi_result_t hue_raster_glyph(hue_raster_face_t *face, uint32_t scalar,
                                     hue_raster_glyph_t *glyph)
{
    DWRITE_GLYPH_METRICS metrics;
    DWRITE_GLYPH_RUN run = {0};
    IDWriteGlyphRunAnalysis *analysis = NULL;
    HRESULT hr;
    rhi_result_t status;

    *glyph = (hue_raster_glyph_t){0};
    hr = IDWriteFontFace_GetGlyphIndices(face->font, &scalar, 1, &glyph->index);
    if (FAILED(hr)) return hue_raster_error(hr);
    if (!glyph->index) return RHI_OK;
    hr = IDWriteFontFace_GetDesignGlyphMetrics(face->font, &glyph->index, 1, &metrics, FALSE);
    if (FAILED(hr)) return hue_raster_error(hr);
    glyph->advance = (float)metrics.advanceWidth * face->scale;
    run.fontFace = face->font;
    run.fontEmSize = face->pixels;
    run.glyphCount = 1;
    run.glyphIndices = &glyph->index;
    run.glyphAdvances = &glyph->advance;
    /* Call through the declaring interface. Some C SDKs macro-expand
     * the inherited Factory5 method name a second time. */
    hr = IDWriteFactory3_CreateGlyphRunAnalysis(
        (IDWriteFactory3 *)face->factory, &run, NULL, DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC,
        DWRITE_MEASURING_MODE_NATURAL, DWRITE_GRID_FIT_MODE_DISABLED,
        DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, 0.0f, 0.0f, &analysis);
    if (FAILED(hr)) return hue_raster_error(hr);
    status = hue_raster_coverage(face, analysis, glyph);
    IDWriteGlyphRunAnalysis_Release(analysis);
    return status;
}

static rhi_result_t hue_raster_kerning(hue_raster_face_t *face, const uint16_t *indices,
                                       uint32_t count, float *pairs)
{
    static const IID face1_id = {
        0xa71efdb4, 0x9fdb, 0x4838, {0xad, 0x90, 0xcf, 0xc3, 0xbe, 0x8c, 0x3d, 0xaf}
    };
    UINT16 sequence[2 * 512];
    INT32 adjustments[2 * 512];
    void *interface_ptr = NULL;
    IDWriteFontFace1 *font;
    uint32_t i, j;
    HRESULT hr;
    if (!count) return RHI_OK;
    if (count > 512) return RHI_ERROR_LIMIT;
    hr = IDWriteFontFace_QueryInterface(face->font, &face1_id, &interface_ptr);
    if (hr == E_NOINTERFACE) return RHI_OK;
    if (FAILED(hr)) return hue_raster_error(hr);
    font = (IDWriteFontFace1 *)interface_ptr;
    if (IDWriteFontFace1_HasKerningPairs(font)) {
        /* Query each row as [left, right0, left, right1, ...]. Even entries
         * are the desired pairs. This API covers the legacy kern table. */
        for (j = 0; j < count; ++j) sequence[2 * j + 1] = indices[j];
        for (i = 0; i < count; ++i) {
            for (j = 0; j < count; ++j) sequence[2 * j] = indices[i];
            hr = IDWriteFontFace1_GetKerningPairAdjustments(font, count * 2, sequence, adjustments);
            if (FAILED(hr)) break;
            for (j = 0; j < count; ++j)
                pairs[i * count + j] = (float)adjustments[2 * j] * face->scale;
        }
    }
    IDWriteFontFace1_Release(font);
    return FAILED(hr) ? hue_raster_error(hr) : RHI_OK;
}

#endif
