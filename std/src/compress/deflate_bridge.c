#include "codec_bridge.h"

/* Build only zlib's core, using its namespaced linkage variant. */
#define Z_PREFIX
#include "vendor/zlib/adler32.c"
#include "vendor/zlib/crc32.c"
#include "vendor/zlib/deflate.c"
#include "vendor/zlib/trees.c"
#include "vendor/zlib/inffast.c"
#include "vendor/zlib/inftrees.c"
#include "vendor/zlib/inflate.c"
#undef GZIP
#include "vendor/zlib/zutil.c"

#include <stdlib.h>

struct hue_deflate_decoder {
    z_stream context;
    struct hue_codec_progress progress;
};

struct hue_deflate_encoder {
    z_stream context;
    struct hue_codec_progress progress;
    uint8_t ending;
};

uint64_t hue_std_deflate_encode(const uint8_t *input, uint64_t input_len,
                                uint8_t *output, uint64_t output_len) {
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX) {
        return hue_codec_error(HUE_CODEC_UNSUPPORTED);
    }
    if (!output_len) return hue_codec_error(HUE_CODEC_LIMIT);
    z_stream context = {0};
    int result = deflateInit2(&context, 1, Z_DEFLATED, -MAX_WBITS, 8, Z_DEFAULT_STRATEGY);
    if (result != Z_OK) return hue_codec_error(
        result == Z_MEM_ERROR ? HUE_CODEC_MEMORY : HUE_CODEC_INVALID);

    uint8_t dummy = 0;
    context.next_in = (z_const Bytef *)(input_len ? input : &dummy);
    context.avail_in = (uInt)input_len;
    context.next_out = output;
    context.avail_out = (uInt)output_len;
    result = deflate(&context, Z_FINISH);
    uint64_t count = output_len - context.avail_out;
    deflateEnd(&context);
    if (result == Z_STREAM_END) return count;
    if (result == Z_OK || result == Z_BUF_ERROR) return hue_codec_error(HUE_CODEC_LIMIT);
    return hue_codec_error(result == Z_MEM_ERROR ? HUE_CODEC_MEMORY : HUE_CODEC_INVALID);
}

void *hue_std_deflate_open_decoder(uint64_t max_output) {
    if (max_output > HUE_CODEC_MAX) return NULL;
    struct hue_deflate_decoder *state = calloc(1, sizeof *state);
    if (!state) return NULL;
    if (inflateInit2(&state->context, -MAX_WBITS) != Z_OK) {
        free(state);
        return NULL;
    }
    state->progress.limit = (size_t)max_output;
    return state;
}

void *hue_std_deflate_open_encoder(uint64_t max_output) {
    if (max_output > HUE_CODEC_MAX) return NULL;
    struct hue_deflate_encoder *state = calloc(1, sizeof *state);
    if (!state) return NULL;
    if (deflateInit2(&state->context, 1, Z_DEFLATED, -MAX_WBITS, 8, Z_DEFAULT_STRATEGY) != Z_OK) {
        free(state);
        return NULL;
    }
    state->progress.limit = (size_t)max_output;
    return state;
}

void hue_std_deflate_close_encoder(void *handle) {
    struct hue_deflate_encoder *state = handle;
    deflateEnd(&state->context);
    free(state);
}

uint64_t hue_std_deflate_encode_consumed(void *handle) {
    return ((struct hue_deflate_encoder *)handle)->progress.consumed;
}

uint64_t hue_std_deflate_encode_written(void *handle) {
    return ((struct hue_deflate_encoder *)handle)->progress.written;
}

uint8_t hue_std_deflate_encode_step(void *handle, const uint8_t *input, uint64_t input_len,
                                    uint8_t *output, uint64_t output_len, uint8_t final_chunk) {
    struct hue_deflate_encoder *state = handle;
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
    z_stream *ctx = &state->context;
    ctx->next_in = (z_const Bytef *)(input_len ? input : &dummy_in);
    ctx->avail_in = (uInt)input_len;
    ctx->next_out = space.probing ? &probe : output;
    ctx->avail_out = (uInt)(space.probing ? 1 : space.capacity);
    int result = deflate(ctx, final_chunk ? Z_FINISH : Z_NO_FLUSH);
    progress->consumed = (size_t)input_len - ctx->avail_in;
    size_t count = (space.probing ? 1 : space.capacity) - ctx->avail_out;
    ctx->next_in = Z_NULL;
    ctx->next_out = Z_NULL;
    ctx->avail_in = 0;
    ctx->avail_out = 0;
    if (space.probing && count) return progress->status = HUE_CODEC_LIMIT;
    progress->written = count;
    progress->total += count;
    if (result == Z_STREAM_END) return progress->status = HUE_CODEC_DONE;
    if (result == Z_MEM_ERROR) return progress->status = HUE_CODEC_MEMORY;
    if (result != Z_OK && result != Z_BUF_ERROR) return progress->status = HUE_CODEC_INVALID;
    return HUE_CODEC_MORE;
}

void hue_std_deflate_close_decoder(void *handle) {
    struct hue_deflate_decoder *state = handle;
    inflateEnd(&state->context);
    free(state);
}

uint64_t hue_std_deflate_consumed(void *handle) {
    return ((struct hue_deflate_decoder *)handle)->progress.consumed;
}

uint64_t hue_std_deflate_written(void *handle) {
    return ((struct hue_deflate_decoder *)handle)->progress.written;
}

uint8_t hue_std_deflate_step(void *handle, const uint8_t *input, uint64_t input_len,
                             uint8_t *output, uint64_t output_len, uint8_t final_chunk) {
    struct hue_deflate_decoder *state = handle;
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
    z_stream *ctx = &state->context;
    ctx->next_in = (z_const Bytef *)(input_len ? input : &dummy_in);
    ctx->avail_in = (uInt)input_len;
    ctx->next_out = space.probing ? &probe : output;
    ctx->avail_out = (uInt)(space.probing ? 1 : space.capacity);
    int result = inflate(ctx, Z_NO_FLUSH);
    progress->consumed = (size_t)input_len - ctx->avail_in;
    size_t count = (space.probing ? 1 : space.capacity) - ctx->avail_out;
    /* zlib retains these cursors in its public stream object until the next
       step. Clear them while the chunk is still borrowed from Hue. */
    ctx->next_in = Z_NULL;
    ctx->next_out = Z_NULL;
    ctx->avail_in = 0;
    ctx->avail_out = 0;
    if (space.probing && count) return progress->status = HUE_CODEC_LIMIT;
    progress->written = count;
    progress->total += count;
    if (result == Z_STREAM_END) return progress->status = HUE_CODEC_DONE;
    if (result == Z_MEM_ERROR) return progress->status = HUE_CODEC_MEMORY;
    if (result != Z_OK && result != Z_BUF_ERROR) return progress->status = HUE_CODEC_INVALID;
    if (final_chunk && !progress->consumed && !count) return progress->status = HUE_CODEC_TRUNCATED;
    return HUE_CODEC_MORE;
}

uint64_t hue_std_deflate_decode(const uint8_t *input, uint64_t input_len,
                                uint8_t *output, uint64_t output_len, uint64_t max_output) {
    if (input_len > HUE_CODEC_MAX || output_len > HUE_CODEC_MAX) {
        return hue_codec_error(HUE_CODEC_UNSUPPORTED);
    }
    size_t capacity = hue_codec_min((size_t)output_len, (size_t)max_output);
    struct hue_deflate_decoder *state = hue_std_deflate_open_decoder(capacity);
    if (!state) return hue_codec_error(HUE_CODEC_MEMORY);
    size_t consumed = 0;
    size_t written = 0;
    uint8_t status;
    do {
        status = hue_std_deflate_step(state,
            input_len ? input + consumed : input, input_len - consumed,
            output_len ? output + written : output, capacity - written, 1);
        consumed += state->progress.consumed;
        written += state->progress.written;
    } while (status == HUE_CODEC_MORE);
    hue_std_deflate_close_decoder(state);
    if (status == HUE_CODEC_DONE) {
        return consumed == input_len ? written : hue_codec_error(HUE_CODEC_INVALID);
    }
    return hue_codec_error(status);
}
