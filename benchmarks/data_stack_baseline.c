#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

typedef struct { bool present; uint32_t payload; } Checked;

#ifndef RUST_KERNEL
typedef struct { const uint32_t *data; size_t len; } Slice;

static uint32_t checksum(Slice p, Slice i) {
    return (p.data[0] >> 1) ^ (p.data[1] << 3)
        ^ (p.data[2] >> 5) ^ (p.data[3] << 7)
        ^ (i.data[0] << 2) ^ (i.data[1] >> 3)
        ^ (i.data[2] >> 11) ^ (i.data[3] << 4);
}

#define P0 seed
#define P1 ((seed >> 3) ^ UINT32_C(2654435769))
#define P2 ((seed << 5) ^ (seed >> 7))
#define P3 (seed ^ UINT32_C(2779096485))
#define I0 (seed ^ UINT32_C(1664525))
#define I1 (seed >> 2)
#define I2 ((seed << 3) ^ UINT32_C(1013904223))
#define I3 ((seed >> 4) ^ UINT32_C(65599))

#define APPEND(buffer, value) do { \
    (buffer).data[(buffer).len] = value; \
    ++(buffer).len; \
} while (0)

#if STORAGE == 2
#define FIRST_APPEND(buffer, item) do { \
    uint32_t candidate = item; \
    (buffer).data = realloc(NULL, 4 * sizeof(uint32_t)); \
    if (!(buffer).data) goto release; \
    (buffer).cap = 4; \
    APPEND(buffer, candidate); \
} while (0)
#else
#define FIRST_APPEND(buffer, item) APPEND(buffer, item)
#endif

static Checked step(uint32_t seed) {
#if STORAGE == 0
    const uint32_t positions[4] = {P0, P1, P2, P3};
    const uint32_t indices[4] = {I0, I1, I2, I3};
    return (Checked){true, checksum((Slice){positions, 4}, (Slice){indices, 4})};
#else
    Checked result = {false, 0};
#if STORAGE == 1
    typedef struct { uint32_t *data; size_t len; } Buffer;
    static uint32_t position_backing[4], index_backing[4];
    Buffer positions = {position_backing, 0};
    Buffer indices = {index_backing, 0};
#else
    typedef struct { uint32_t *data; size_t len, cap; } Buffer;
    Buffer positions = {0}, indices = {0};
#endif
    FIRST_APPEND(positions, P0);
    FIRST_APPEND(indices, I0);
    APPEND(positions, P1);
    APPEND(indices, I1);
    APPEND(positions, P2);
    APPEND(indices, I2);
    APPEND(positions, P3);
    APPEND(indices, I3);
    result = (Checked){true, checksum((Slice){positions.data, positions.len},
                                      (Slice){indices.data, indices.len})};
#if STORAGE == 2
release:
    if (indices.data) free(indices.data);
    if (positions.data) free(positions.data);
#endif
    return result;
#endif
}

#define BATCH(name, previous) \
    static Checked name(uint32_t value) { \
        for (size_t index = 0; index < 16; ++index) { \
            Checked next = previous(value); \
            if (!next.present) return next; \
            value = next.payload; \
        } \
        return (Checked){true, value}; \
    }

BATCH(batch_0, step)
BATCH(batch_1, batch_0)
BATCH(batch_2, batch_1)
BATCH(batch_3, batch_2)
BATCH(data_stack_run, batch_3)
#else
extern Checked data_stack_run(uint32_t seed);
#endif

int main(void) {
    Checked result = data_stack_run(UINT32_C(123456789));
    if (!result.present) return 251;
    return (int)(result.payload % 251);
}
