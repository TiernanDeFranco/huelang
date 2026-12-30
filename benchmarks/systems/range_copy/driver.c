// Windows x64 comparison using the same C ABI, bounds policy and call shape.
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct { uint8_t bytes[256]; } Block;
typedef int32_t (*Move)(Block *, size_t, size_t, size_t);
extern int32_t hue_move(Block *, size_t, size_t, size_t);

static int32_t c_move(Block *block, size_t src, size_t dst, size_t count) {
    if (src > 256 || dst > 256 || count > 256 - src || count > 256 - dst) return 0;
    if (src != dst && count) memmove(block->bytes + dst, block->bytes + src, count);
    return 1;
}

static Block seed(void) {
    Block data;
    for (size_t i = 0; i < sizeof(data); i++) data.bytes[i] = (uint8_t)(i * 13 + 7);
    return data;
}

// Keep calls indirect and observable. Alternate directions to preserve a
// nonuniform buffer, and compare every final byte outside the timed region.
static int run(Move volatile move, size_t n, size_t repeats, double hz,
               Block *data, double *ns) {
    LARGE_INTEGER begin, end;
    *data = seed();
    if (!QueryPerformanceCounter(&begin)) return 0;
    for (size_t i = 0; i < repeats; i++) {
        if (move(data, 0, 1, n) != 1 || move(data, 1, 0, n) != 1) return 0;
    }
    if (!QueryPerformanceCounter(&end) || end.QuadPart <= begin.QuadPart) return 0;
    *ns = (end.QuadPart - begin.QuadPart) * 1e9 / (hz * 2 * repeats);
    return 1;
}

int32_t compare_moves(void) {
    LARGE_INTEGER clock;
    if (!QueryPerformanceFrequency(&clock) || clock.QuadPart <= 0) return 1;
    size_t cases[] = {0, 1, 2, 7, 8, 15, 16, 31, 63, 127, 128, 240, 255, 256, 257, SIZE_MAX};
    for (size_t a = 0; a < 16; a++)
    for (size_t b = 0; b < 16; b++)
    for (size_t c = 0; c < 16; c++) {
        Block ref = seed(), test = ref;
        int ok = c_move(&ref, cases[a], cases[b], cases[c]);
        int got = hue_move(&test, cases[a], cases[b], cases[c]);
        if (ok != got || memcmp(&ref, &test, sizeof(ref)) != 0) return 2;
    }
    puts("bytes,sample,hue_ns,c_ns");
    size_t lengths[] = {8, 64, 240};
    for (size_t l = 0; l < 3; l++) {
        for (int sample = -1; sample < 12; sample++) {
            Block results[2];
            double ns[2];
            for (int slot = 0; slot < 2; slot++) {
                int arm = slot ^ ((sample + 1) % 2);
                if (!run(arm ? c_move : hue_move, lengths[l], 100000, (double)clock.QuadPart,
                         &results[arm], &ns[arm])) return 3;
            }
            if (memcmp(&results[0], &results[1], sizeof(Block)) != 0) return 4;
            if (sample >= 0) printf("%zu,%d,%.3f,%.3f\n", lengths[l], sample, ns[0], ns[1]);
        }
    }
    return 0;
}
