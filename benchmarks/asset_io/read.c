#include "clock.h"
#include <inttypes.h>
#include <stdio.h>

#ifdef BENCH_DEFLATE
uint64_t hue_std_deflate_decode(const uint8_t *, uint64_t, uint8_t *, uint64_t, uint64_t);
uint64_t hue_bench_codec_allocations(void);
#endif

static uint32_t sample(const uint8_t *data, size_t size, size_t frame) {
    if (size == 0 || frame >= 2040) return 0;
    size_t count = data[0], block = frame / 8;
    size_t minimum = 1 + count * 3, offset = 1 + block * 3;
    if (block >= count || size < minimum || offset + 2 >= size) return 0;
    size_t start = data[offset] + (unsigned)data[offset + 1] * 256;
    size_t width = data[offset + 2];
    if (width > 12 || start < minimum || start + width > size) return 0;
    if (!width) return 0;
    size_t bit = frame % 8 * width, shift = bit % 8;
    size_t count_bytes = (shift + width + 7) / 8;
    uint32_t value = 0;
    for (size_t i = 0; i < count_bytes; ++i)
        value |= (uint32_t)data[start + bit / 8 + i] << (i * 8);
    return (value >> shift) & ((1u << width) - 1);
}

int main(void) {
    uint8_t storage[4096];
    uint64_t start = ticks();
#ifdef BENCH_DEFLATE
    FILE *file = fopen("track.deflate", "rb");
#else
    FILE *file = fopen("track.bin", "rb");
#endif
    if (!file) return 1;
    size_t len = fread(storage, 1, sizeof(storage), file);
    if (ferror(file) || !feof(file) || fclose(file)) return 1;
    uint64_t loaded = ticks(), decoded = loaded, checksum = 0;
    int64_t allocations = -1;
    const uint8_t *data = storage;
#ifdef BENCH_DEFLATE
    uint8_t output[4096];
    len = hue_std_deflate_decode(storage, len, output, sizeof(output), sizeof(output));
    if (len > sizeof(output)) return 1;
    data = output;
    decoded = ticks();
    allocations = (int64_t)hue_bench_codec_allocations();
#endif
    for (size_t q = 0; q < 32; ++q) checksum += sample(data, len, q * 3571 % 2040);
    uint64_t end = ticks();
    printf("%" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIi64 "\n",
        loaded - start, decoded - loaded, end - decoded, checksum, peak_kib(), allocations);
    return 0;
}
