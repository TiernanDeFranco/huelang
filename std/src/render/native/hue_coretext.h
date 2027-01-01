/* Apple native outline provider for the shared immutable Hue glyph atlas.
 * The font is private to this bake; no font registration, system fallback,
 * process-global cache, dynamic loading or retained caller bytes. */
#ifndef HUE_RENDER_CORETEXT_H
#define HUE_RENDER_CORETEXT_H
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <CoreText/CoreText.h>

typedef struct hue_raster_face {
    CTFontRef font;
    uint8_t *coverage;
    size_t capacity;
    float pixels, scale, ascent, line_height;
} hue_raster_face_t;

typedef struct hue_raster_glyph {
    uint16_t index;
    int32_t left, top;
    uint32_t width, height;
    float advance;
    const uint8_t *coverage;
} hue_raster_glyph_t;

static void hue_raster_close(hue_raster_face_t *face)
{
    free(face->coverage);
    if (face->font) CFRelease(face->font);
    *face = (hue_raster_face_t){0};
}

static uint16_t hue_sfnt_u16(const uint8_t *p)
{
    return (uint16_t)((uint16_t)p[0] << 8 | p[1]);
}

static uint32_t hue_sfnt_u32(const uint8_t *p)
{
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

static rhi_result_t hue_raster_open(hue_raster_face_t *face, const uint8_t *bytes,
                                    uint64_t size, float pixels)
{
    *face = (hue_raster_face_t){0};
    if (!bytes || size < 12 || size > 64u * 1024u * 1024u ||
        !isfinite(pixels) || pixels < 1 || pixels > 128) return RHI_ERROR_INVALID_ARGUMENT;
    /* Admit single-face sfnt outlines only; avoid arbitrary provider formats
       or selecting an undocumented member from a font collection. */
    uint32_t signature = hue_sfnt_u32(bytes);
    if (signature != UINT32_C(0x00010000) && signature != UINT32_C(0x4f54544f) &&
        signature != UINT32_C(0x74727565)) return RHI_ERROR_UNSUPPORTED;
    uint32_t tables = hue_sfnt_u16(bytes + 4);
    if (!tables || tables > (size - 12) / 16) return RHI_ERROR_INVALID_ARGUMENT;
    for (uint32_t i = 0; i < tables; ++i) {
        const uint8_t *row = bytes + 12 + 16 * i;
        uint32_t offset = hue_sfnt_u32(row + 8), length = hue_sfnt_u32(row + 12);
        if (offset > size || length > size - offset) return RHI_ERROR_INVALID_ARGUMENT;
    }
    CFDataRef data = CFDataCreate(kCFAllocatorDefault, bytes, (CFIndex)size);
    if (!data) return RHI_ERROR_OUT_OF_MEMORY;
    CGDataProviderRef provider = CGDataProviderCreateWithCFData(data);
    CFRelease(data);
    if (!provider) return RHI_ERROR_OUT_OF_MEMORY;
    CGFontRef graphics = CGFontCreateWithDataProvider(provider);
    CGDataProviderRelease(provider);
    if (!graphics) return RHI_ERROR_INVALID_ARGUMENT;
    face->font = CTFontCreateWithGraphicsFont(graphics, pixels, NULL, NULL);
    CGFontRelease(graphics);
    if (!face->font) return RHI_ERROR_INVALID_ARGUMENT;
    unsigned units = CTFontGetUnitsPerEm(face->font);
    if (!units) return RHI_ERROR_INVALID_ARGUMENT;
    face->pixels = pixels;
    face->scale = pixels / (float)units;
    face->ascent = (float)CTFontGetAscent(face->font);
    face->line_height = face->ascent + (float)CTFontGetDescent(face->font) +
                        (float)CTFontGetLeading(face->font);
    if (!isfinite(face->ascent) || face->ascent < 0 || face->ascent > 4096 || !isfinite(face->line_height) ||
        !(face->line_height > 0) || face->line_height > 4096) return RHI_ERROR_INVALID_ARGUMENT;
    return RHI_OK;
}

static rhi_result_t hue_raster_glyph(hue_raster_face_t *face, uint32_t scalar,
                                     hue_raster_glyph_t *glyph)
{
    *glyph = (hue_raster_glyph_t){0};
    UniChar utf16[2] = {0};
    CFIndex count = 1;
    if (scalar > 0x10ffffu || (scalar >= 0xd800u && scalar <= 0xdfffu))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (scalar < 0x10000u) utf16[0] = (UniChar)scalar;
    else {
        uint32_t value = scalar - 0x10000u;
        utf16[0] = (UniChar)(0xd800u + (value >> 10));
        utf16[1] = (UniChar)(0xdc00u + (value & 1023u));
        count = 2;
    }
    CGGlyph indices[2] = {0};
    /* CoreText maps a surrogate pair to its first glyph slot; the trailing
       code unit has glyph zero. Never substitute a system family. */
    bool mapped = CTFontGetGlyphsForCharacters(face->font, utf16, indices, count);
    if (!mapped && count == 1) return RHI_OK;
    if (!indices[0] || (count == 2 && indices[1])) return RHI_OK;
    glyph->index = indices[0];
    CGSize advance;
    CTFontGetAdvancesForGlyphs(face->font, kCTFontOrientationHorizontal, indices, &advance, 1);
    if (!isfinite(advance.width) || advance.width < 0 || advance.width > 4096)
        return RHI_ERROR_INVALID_ARGUMENT;
    glyph->advance = (float)advance.width;
    CGPathRef path = CTFontCreatePathForGlyph(face->font, indices[0], NULL);
    if (!path) {
        CGRect box;
        CTFontGetBoundingRectsForGlyphs(face->font, kCTFontOrientationHorizontal, indices, &box, 1);
        /* Blank advance-only glyphs are legitimate; a nonempty non-outline
           glyph (e.g. bitmap/color) is a separate unsupported capability. */
        return CGRectIsEmpty(box) ? RHI_OK : RHI_ERROR_UNSUPPORTED;
    }
    if (CGPathIsEmpty(path)) { CGPathRelease(path); return RHI_OK; }
    CGRect bounds = CGPathGetPathBoundingBox(path);
    double left = floor(CGRectGetMinX(bounds)) - 1;
    double right = ceil(CGRectGetMaxX(bounds)) + 1;
    double bottom = floor(CGRectGetMinY(bounds)) - 1;
    double top = ceil(CGRectGetMaxY(bounds)) + 1;
    if (!isfinite(left) || !isfinite(right) || !isfinite(bottom) || !isfinite(top) ||
        left < -4096 || right > 4096 || bottom < -4096 || top > 4096 ||
        right <= left || top <= bottom || right-left > 4096 || top-bottom > 4096) {
        CGPathRelease(path); return RHI_ERROR_LIMIT;
    }
    uint32_t width = (uint32_t)(right-left), height = (uint32_t)(top-bottom);
    /* Native aligned row stride; compact into the shared top-left atlas
       after CGContext is released. */
    size_t stride = ((size_t)width + 15u) & ~(size_t)15u;
    size_t bytes = stride * height;
    if (bytes > face->capacity) {
        uint8_t *coverage = realloc(face->coverage, bytes);
        if (!coverage) { CGPathRelease(path); return RHI_ERROR_OUT_OF_MEMORY; }
        face->coverage = coverage; face->capacity = bytes;
    }
    memset(face->coverage, 0, bytes);
    CGColorSpaceRef gray = CGColorSpaceCreateDeviceGray();
    if (!gray) { CGPathRelease(path); return RHI_ERROR_OUT_OF_MEMORY; }
    CGContextRef context = CGBitmapContextCreate(face->coverage, width, height, 8, stride,
                                                    gray, kCGImageAlphaNone);
    CGColorSpaceRelease(gray);
    if (!context) { CGPathRelease(path); return RHI_ERROR_BACKEND; }
    CGContextSetAllowsAntialiasing(context, true);
    CGContextSetShouldAntialias(context, true);
    CGContextSetGrayFillColor(context, 1, 1);
    CGContextTranslateCTM(context, -left, -bottom);
    CGContextAddPath(context, path);
    CGContextFillPath(context);
    CGContextRelease(context);
    CGPathRelease(path);
    for (uint32_t row = 0; row < height; ++row)
        memmove(face->coverage + (size_t)row * width, face->coverage + (size_t)row * stride, width);
    glyph->left = (int32_t)left;
    glyph->top = -(int32_t)top;
    glyph->width = width; glyph->height = height; glyph->coverage = face->coverage;
    return RHI_OK;
}

/* DirectWrite's existing scalar atlas handles legacy kern pairs, not shaping.
 * Parse only the horizontal OpenType version-0 format-0 pair table returned
 * by CoreText; do not invent GPOS/AAT shaping or fallback. Every length and
 * sorted key is checked before lookup. Unknown complete formats are skipped. */
static rhi_result_t hue_raster_kerning(hue_raster_face_t *face, const uint16_t *indices,
                                     uint32_t count, float *pairs)
{
    if (count > HUE_TYPEFACE_MAX_GLYPHS) return RHI_ERROR_LIMIT;
    CFDataRef table = CTFontCopyTable(face->font, kCTFontTableKern, kCTFontTableOptionNoOptions);
    if (!table) return RHI_OK;
    const uint8_t *p = CFDataGetBytePtr(table);
    CFIndex signed_length = CFDataGetLength(table);
    rhi_result_t result = RHI_OK;
    if (signed_length < 4 || !p) { result = RHI_ERROR_INVALID_ARGUMENT; goto done; }
    size_t length = (size_t)signed_length;
    if (hue_sfnt_u16(p) != 0) goto done; /* e.g. AAT version 1 */
    uint32_t subtables = hue_sfnt_u16(p + 2);
    size_t offset = 4;
    uint32_t total_pairs = 0;
    if (subtables > 256) { result = RHI_ERROR_LIMIT; goto done; }
    for (uint32_t s = 0; s < subtables; ++s) {
        if (offset > length || length-offset < 6) { result = RHI_ERROR_INVALID_ARGUMENT; goto done; }
        const uint8_t *sub = p + offset;
        uint32_t size = hue_sfnt_u16(sub + 2), coverage = hue_sfnt_u16(sub + 4);
        if (size < 6 || size > length-offset) { result = RHI_ERROR_INVALID_ARGUMENT; goto done; }
        offset += size;
        if (hue_sfnt_u16(sub) != 0 || (coverage >> 8) != 0 ||
            !(coverage & 1u) || (coverage & 6u)) continue;
        if (size < 14) { result = RHI_ERROR_INVALID_ARGUMENT; goto done; }
        uint32_t n = hue_sfnt_u16(sub + 6);
        if (n > (size-14)/6) { result = RHI_ERROR_INVALID_ARGUMENT; goto done; }
        if (n > 65536u-total_pairs) { result = RHI_ERROR_LIMIT; goto done; }
        total_pairs += n;
        const uint8_t *records = sub + 14;
        for (uint32_t i = 1; i < n; ++i)
            if (hue_sfnt_u32(records + (i-1)*6) >= hue_sfnt_u32(records + i*6)) {
                result = RHI_ERROR_INVALID_ARGUMENT; goto done;
            }
        for (uint32_t i = 0; i < count; ++i) for (uint32_t j = 0; j < count; ++j) {
            if (!indices[i] || !indices[j]) continue;
            uint32_t key = (uint32_t)indices[i] << 16 | indices[j];
            uint32_t lo = 0, hi = n;
            while (lo < hi) {
                uint32_t mid = lo + (hi-lo)/2;
                if (hue_sfnt_u32(records + mid*6) < key) lo = mid+1; else hi = mid;
            }
            if (lo < n && hue_sfnt_u32(records + lo*6) == key) {
                uint32_t raw = hue_sfnt_u16(records + lo*6 + 4);
                int32_t value = raw < 32768 ? (int32_t)raw : (int32_t)raw - 65536;
                float amount = value * face->scale;
                if (coverage & 8u) pairs[i*count+j] = amount;
                else pairs[i*count+j] += amount;
                if (!isfinite(pairs[i*count+j]) || fabsf(pairs[i*count+j]) > 4096) {
                    result = RHI_ERROR_LIMIT; goto done;
                }
            }
        }
    }
done:
    CFRelease(table);
    return result;
}
#endif
