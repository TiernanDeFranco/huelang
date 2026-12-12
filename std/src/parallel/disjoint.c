#include "pool.h"
#include <stdint.h>

typedef void (*visit_u64)(uint64_t *, uint64_t);
typedef void (*visit_i32)(int32_t *, int32_t);
typedef void (*visit_chunk_u64)(uint64_t *, uint64_t, uint64_t);

struct u64_work {
    uint64_t *items;
    visit_u64 visit;
    uint64_t context;
};

struct i32_work {
    int32_t *items;
    visit_i32 visit;
    int32_t context;
};

static void run_u64(void *context, size_t begin, size_t end) {
    const struct u64_work *work = context;
    for (size_t i = begin; i < end; ++i) {
        work->visit(&work->items[i], work->context);
    }
}

static void run_i32(void *context, size_t begin, size_t end) {
    const struct i32_work *work = context;
    for (size_t i = begin; i < end; ++i) {
        work->visit(&work->items[i], work->context);
    }
}

void hue_std_parallel_for_each_u64_mut(
    void *pool, uint64_t *items, uint64_t len, visit_u64 visit, uint64_t context
) {
    struct u64_work work = {items, visit, context};
    hue_std_parallel_run(pool, len, run_u64, &work);
}

void hue_std_parallel_for_each_i32_mut(
    void *pool, int32_t *items, uint64_t len, visit_i32 visit, int32_t context
) {
    struct i32_work work = {items, visit, context};
    hue_std_parallel_run(pool, len, run_i32, &work);
}

struct chunk_work {
    uint64_t *items;
    size_t length;
    size_t chunk_len;
    visit_chunk_u64 visit;
    uint64_t context;
};

static void run_fixed_chunks(void *context, size_t begin, size_t end) {
    const struct chunk_work *work = context;
    for (size_t chunk = begin; chunk < end; ++chunk) {
        size_t offset = chunk * work->chunk_len;
        size_t remaining = work->length - offset;
        size_t count = remaining < work->chunk_len ? remaining : work->chunk_len;
        work->visit(work->items + offset, count, work->context);
    }
}

void hue_std_parallel_for_each_chunk_u64_mut(
    void *pool, uint64_t *items, uint64_t len, uint64_t chunk_len,
    visit_chunk_u64 visit, uint64_t context
) {
    struct chunk_work work = {items, len, chunk_len, visit, context};
    size_t count = len / chunk_len + (len % chunk_len != 0);
    hue_std_parallel_run_weighted(pool, count, len, run_fixed_chunks, &work);
}

struct paired_work {
    struct u64_work first;
    struct u64_work second;
    size_t boundary;
};

static void run_pair(void *context, size_t begin, size_t end) {
    struct paired_work *work = context;
    size_t boundary = work->boundary;
    if (begin < boundary) {
        run_u64(&work->first, begin, end < boundary ? end : boundary);
    }
    if (end > boundary) {
        run_u64(&work->second, begin > boundary ? begin - boundary : 0, end - boundary);
    }
}

void hue_std_parallel_for_each_pair_u64_mut(
    void *pool,
    uint64_t *first, uint64_t first_len, visit_u64 first_visit,
    uint64_t *second, uint64_t second_len, visit_u64 second_visit,
    uint64_t context
) {
    struct paired_work work = {{first, first_visit, context}, {second, second_visit, context}, first_len};
    // The distinct, nonzero-sized live extents establish that the combined
    // element count fits size_t on the supported 64-bit targets.
    hue_std_parallel_run(pool, first_len + second_len, run_pair, &work);
}
