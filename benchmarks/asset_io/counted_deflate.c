#include <stdint.h>
#include <stdlib.h>

static uint64_t allocation_calls;

static void *counted_malloc(size_t size) {
    ++allocation_calls;
    return malloc(size);
}

static void *counted_calloc(size_t count, size_t size) {
    ++allocation_calls;
    return calloc(count, size);
}

#define malloc counted_malloc
#define calloc counted_calloc
#include "../../std/src/compress/deflate_bridge.c"
#undef malloc
#undef calloc

uint64_t hue_bench_codec_allocations(void) {
    return allocation_calls;
}
