#ifndef HUE_STD_CODEC_BRIDGE_H
#define HUE_STD_CODEC_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#define HUE_CODEC_MAX UINT64_C(2147483647)

enum {
    HUE_CODEC_MORE = 0,
    HUE_CODEC_LIMIT = 1,
    HUE_CODEC_INVALID = 2,
    HUE_CODEC_TRUNCATED = 3,
    HUE_CODEC_MEMORY = 4,
    HUE_CODEC_UNSUPPORTED = 5,
    HUE_CODEC_DONE = 7,
};

struct hue_codec_progress {
    size_t limit;
    size_t total;
    size_t consumed;
    size_t written;
    uint8_t status;
};

struct hue_codec_output {
    size_t capacity;
    int probing;
};

static struct hue_codec_output hue_codec_output_space(
    const struct hue_codec_progress *progress, size_t output_len
) {
    size_t remaining = progress->limit - progress->total;
    return (struct hue_codec_output) {
        output_len < remaining ? output_len : remaining, remaining == 0
    };
}

static uint64_t hue_codec_error(uint8_t status) {
    return HUE_CODEC_MAX + status;
}

static size_t hue_codec_min(size_t left, size_t right) {
    return left < right ? left : right;
}

#endif
