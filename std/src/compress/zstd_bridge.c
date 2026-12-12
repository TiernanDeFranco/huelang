#include "codec_bridge.h"
#include "vendor/zstd/zstd.h"
#include "vendor/zstd/zstd_errors.h"

#include <stdlib.h>

struct hue_zstd_decoder {
    ZSTD_DCtx *context;
    struct hue_codec_progress progress;
};

struct hue_zstd_encoder {
    ZSTD_CCtx *context;
    struct hue_codec_progress progress;
    uint8_t ending;
};

static uint8_t hue_zstd_error(size_t last) {
    switch (ZSTD_getErrorCode(last)) {
        case ZSTD_error_memory_allocation: return HUE_CODEC_MEMORY;
        case ZSTD_error_frameParameter_windowTooLarge:
        case ZSTD_error_dstSize_tooSmall: return HUE_CODEC_LIMIT;
        default: return HUE_CODEC_INVALID;
    }
}

uint64_t hue_std_zstd_encode(const uint8_t *input, uint64_t input_len,
                             uint8_t *output, uint64_t output_len) {
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX) {
        return hue_codec_error(HUE_CODEC_UNSUPPORTED);
    }
    uint8_t dummy = 0;
    size_t result = ZSTD_compress(output_len ? output : &dummy, (size_t)output_len,
                                  input_len ? input : &dummy, (size_t)input_len, 1);
    return ZSTD_isError(result) ? hue_codec_error(hue_zstd_error(result)) : result;
}

void *hue_std_zstd_open_encoder(uint64_t max_output) {
    if (max_output > HUE_CODEC_MAX) return NULL;
    struct hue_zstd_encoder *state = calloc(1, sizeof *state);
    if (!state) return NULL;
    state->context = ZSTD_createCCtx();
    if (!state->context ||
        ZSTD_isError(ZSTD_CCtx_setParameter(state->context, ZSTD_c_compressionLevel, 1))) {
        ZSTD_freeCCtx(state->context);
        free(state);
        return NULL;
    }
    state->progress.limit = (size_t)max_output;
    return state;
}

void hue_std_zstd_close_encoder(void *handle) {
    struct hue_zstd_encoder *state = handle;
    ZSTD_freeCCtx(state->context);
    free(state);
}

uint64_t hue_std_zstd_encode_consumed(void *handle) {
    return ((struct hue_zstd_encoder *)handle)->progress.consumed;
}

uint64_t hue_std_zstd_encode_written(void *handle) {
    return ((struct hue_zstd_encoder *)handle)->progress.written;
}

uint8_t hue_std_zstd_encode_step(void *handle, const uint8_t *input, uint64_t input_len,
                                 uint8_t *output, uint64_t output_len, uint8_t final_chunk) {
    struct hue_zstd_encoder *state = handle;
    struct hue_codec_progress *progress = &state->progress;
    progress->consumed = 0;
    progress->written = 0;
    if (progress->status != HUE_CODEC_MORE) return progress->status;
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX ||
        final_chunk > 1 || final_chunk < state->ending) {
        return progress->status = HUE_CODEC_UNSUPPORTED;
    }
    state->ending = final_chunk;
    struct hue_codec_output space = hue_codec_output_space(progress, (size_t)output_len);
    if (!space.probing && !space.capacity) return HUE_CODEC_MORE;

    uint8_t dummy_in = 0;
    uint8_t probe = 0;
    ZSTD_inBuffer in = { input_len ? input : &dummy_in, (size_t)input_len, 0 };
    ZSTD_outBuffer out = { space.probing ? &probe : output, space.probing ? 1 : space.capacity, 0 };
    size_t result = ZSTD_compressStream2(state->context, &out, &in,
        final_chunk ? ZSTD_e_end : ZSTD_e_continue);
    progress->consumed = in.pos;
    if (space.probing && out.pos) return progress->status = HUE_CODEC_LIMIT;
    progress->written = out.pos;
    progress->total += out.pos;
    if (ZSTD_isError(result)) return progress->status = hue_zstd_error(result);
    if (final_chunk && !result) return progress->status = HUE_CODEC_DONE;
    return HUE_CODEC_MORE;
}

void *hue_std_zstd_open_decoder_window(uint64_t max_output, uint8_t window_log) {
    if (max_output > HUE_CODEC_MAX || window_log < 10 || window_log > 25) return NULL;
    struct hue_zstd_decoder *state = calloc(1, sizeof *state);
    if (!state) return NULL;
    state->context = ZSTD_createDCtx();
    if (!state->context ||
        ZSTD_isError(ZSTD_DCtx_setParameter(state->context, ZSTD_d_windowLogMax, window_log))) {
        ZSTD_freeDCtx(state->context);
        free(state);
        return NULL;
    }
    state->progress.limit = (size_t)max_output;
    return state;
}

void *hue_std_zstd_open_decoder(uint64_t max_output) {
    return hue_std_zstd_open_decoder_window(max_output, 25);
}

void hue_std_zstd_close_decoder(void *handle) {
    struct hue_zstd_decoder *state = handle;
    ZSTD_freeDCtx(state->context);
    free(state);
}

uint64_t hue_std_zstd_consumed(void *handle) {
    return ((struct hue_zstd_decoder *)handle)->progress.consumed;
}

uint64_t hue_std_zstd_written(void *handle) {
    return ((struct hue_zstd_decoder *)handle)->progress.written;
}

uint8_t hue_std_zstd_step(void *handle, const uint8_t *input, uint64_t input_len,
                          uint8_t *output, uint64_t output_len, uint8_t final_chunk) {
    struct hue_zstd_decoder *state = handle;
    struct hue_codec_progress *progress = &state->progress;
    progress->consumed = 0;
    progress->written = 0;
    if (progress->status != HUE_CODEC_MORE) return progress->status;
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX || final_chunk > 1) {
        return progress->status = HUE_CODEC_UNSUPPORTED;
    }
    struct hue_codec_output space = hue_codec_output_space(progress, (size_t)output_len);
    if (!space.probing && !space.capacity) return HUE_CODEC_MORE;

    uint8_t dummy_in = 0;
    uint8_t probe = 0;
    ZSTD_inBuffer in = { input_len ? input : &dummy_in, (size_t)input_len, 0 };
    ZSTD_outBuffer out = { space.probing ? &probe : output, space.probing ? 1 : space.capacity, 0 };
    size_t result = ZSTD_decompressStream(state->context, &out, &in);
    progress->consumed = in.pos;
    if (space.probing && out.pos) return progress->status = HUE_CODEC_LIMIT;
    progress->written = out.pos;
    progress->total += out.pos;
    if (ZSTD_isError(result)) return progress->status = hue_zstd_error(result);
    if (!result) return progress->status = HUE_CODEC_DONE;
    if (final_chunk && !in.pos && !out.pos) return progress->status = HUE_CODEC_TRUNCATED;
    return HUE_CODEC_MORE;
}

uint64_t hue_std_zstd_decode(const uint8_t *input, uint64_t input_len,
                             uint8_t *output, uint64_t output_len, uint64_t max_output) {
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX) {
        return hue_codec_error(HUE_CODEC_UNSUPPORTED);
    }
    size_t capacity = hue_codec_min((size_t)output_len, (size_t)max_output);
    struct hue_zstd_decoder *state = hue_std_zstd_open_decoder(capacity);
    if (!state) return hue_codec_error(HUE_CODEC_MEMORY);
    size_t consumed = 0;
    size_t written = 0;
    uint8_t status;
    do {
        status = hue_std_zstd_step(state,
            input_len ? input + consumed : input, input_len - consumed,
            output_len ? output + written : output, capacity - written, 1);
        consumed += state->progress.consumed;
        written += state->progress.written;
    } while (status == HUE_CODEC_MORE);
    hue_std_zstd_close_decoder(state);
    if (status == HUE_CODEC_DONE) {
        return consumed == input_len ? written : hue_codec_error(HUE_CODEC_INVALID);
    }
    return hue_codec_error(status);
}
