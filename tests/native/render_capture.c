/* Strict C99 BMP capture regression. */
#ifdef NDEBUG
#error "Assertions are required."
#endif
#include "../../std/src/render/native/hue_capture.c"
#include <assert.h>
#include <stdio.h>

static const uint8_t source_pixels[2u * 2u * 4u] = {
    255, 0, 0, 255, 0, 255, 0, 255,
    0, 0, 255, 255, 255, 255, 255, 255
};
static int fail_readback;
/* Exact old provider mock: target capability query returns zero and no
 * format-specific query is allowed on that provider. */
uint32_t rhi_target_capabilities(const rhi_t *device)
{ assert(device); return 0; }
uint32_t rhi_target_color_format(const rhi_t *device, rhi_target_t target)
{ (void)device; (void)target; assert(!"legacy format query"); return UINT32_MAX; }

rhi_result_t rhi_target_readback(rhi_t *device, rhi_target_t target,
                                 rhi_target_readback_desc_t *desc)
{
    assert(device && target == 7u && desc && desc->row_pitch == 8u);
    if (fail_readback) return RHI_ERROR_BACKEND;
    assert(desc->size == sizeof source_pixels);
    memcpy(desc->pixels, source_pixels, sizeof source_pixels);
    return RHI_OK;
}

static uint32_t u32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static int32_t s32(const uint8_t *p)
{
    return (int32_t)u32(p);
}

int main(void)
{
    const char *path = "hue-render-capture-test.bmp";
    FILE *file;
    uint8_t bytes[70] = {0};
    assert(hue_render_capture_save_bmp((void *)1, 7, 2, 2, path) == RHI_OK);
    file = fopen(path, "rb");
    assert(file && fread(bytes, 1, sizeof bytes, file) == sizeof bytes);
    fclose(file);
    assert(bytes[0] == 'B' && bytes[1] == 'M');
    assert(u32(bytes + 2) == 70u && u32(bytes + 10) == 54u);
    assert(u32(bytes + 14) == 40u && s32(bytes + 18) == 2 && s32(bytes + 22) == -2);
    assert(bytes[26] == 1 && bytes[28] == 24);
    /* Top row, BGR, then two bytes of row padding. */
    assert(bytes[54] == 0 && bytes[55] == 0 && bytes[56] == 255);
    assert(bytes[57] == 0 && bytes[58] == 255 && bytes[59] == 0);
    assert(bytes[60] == 0 && bytes[61] == 0);
    /* Bottom row follows in source order because the DIB is top-down. */
    assert(bytes[62] == 255 && bytes[63] == 0 && bytes[64] == 0);
    assert(bytes[65] == 255 && bytes[66] == 255 && bytes[67] == 255);
    assert(hue_render_capture_save_bmp((void *)1, 7, 0, 2, path) == RHI_ERROR_INVALID_ARGUMENT);
    fail_readback = 1;
    assert(hue_render_capture_save_bmp((void *)1, 7, 2, 2, path) == RHI_ERROR_BACKEND);
    assert(remove(path) == 0);
    puts("BMP capture passed");
    return 0;
}

