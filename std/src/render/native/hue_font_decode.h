#ifndef HUE_RENDER_FONT_DECODE_H
#define HUE_RENDER_FONT_DECODE_H

#include <stddef.h>
#include <stdint.h>

/* Consume a Unicode scalar, or one byte when the input is malformed. */
static uint32_t hue_font_decode(const uint8_t **cursor, const uint8_t *end)
{
    const uint8_t *bytes = *cursor;
    uint32_t scalar, minimum;
    size_t count, i;
    uint8_t head;

    if (bytes == end) return 0;
    head = *bytes;
    *cursor = bytes + 1;
    if (head < 0x80) return head;
    if (head >= 0xc2 && head <= 0xdf) {
        scalar = head & 0x1fu;
        minimum = 0x80;
        count = 2;
    } else if (head >= 0xe0 && head <= 0xef) {
        scalar = head & 0x0fu;
        minimum = 0x800;
        count = 3;
    } else if (head >= 0xf0 && head <= 0xf4) {
        scalar = head & 0x07u;
        minimum = 0x10000;
        count = 4;
    } else {
        return 0x3fu;
    }
    if ((size_t)(end - bytes) < count) return 0x3fu;
    for (i = 1; i < count; ++i) {
        if ((bytes[i] & 0xc0u) != 0x80u) return 0x3fu;
        scalar = (scalar << 6) | (bytes[i] & 0x3fu);
    }
    if (scalar < minimum || scalar > 0x10ffff || (scalar >= 0xd800 && scalar <= 0xdfff))
        return 0x3fu;
    *cursor = bytes + count;
    return scalar;
}

#endif
