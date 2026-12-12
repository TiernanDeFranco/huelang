#include "pool.h"
#include <stdint.h>
#include <string.h>

_Static_assert(sizeof(size_t) == sizeof(uint64_t), "std::parallel uses the x64 Hue ABI");

typedef uint64_t (*map_u64)(uint64_t);
typedef uint64_t (*zip_u64)(uint64_t, uint64_t);

struct map_job {
    map_u64 apply;
    const uint64_t *input;
    uint64_t *output;
};

static void run_map(void *context, size_t begin, size_t end) {
    const struct map_job *job = context;
    for (size_t index = begin; index < end; ++index) {
        job->output[index] = job->apply(job->input[index]);
    }
}

void hue_std_parallel_map_u64(void *pool, map_u64 apply, const uint64_t *input,
                              size_t len, uint64_t *output, size_t output_len) {
    (void)output_len; // Hue verifies the matching slice lengths.
    struct map_job job = { apply, input, output };
    hue_std_parallel_run(pool, len, run_map, &job);
}

static void run_indices(void *context, size_t begin, size_t end) {
    const struct map_job *job = context;
    for (size_t index = begin; index < end; ++index) {
        job->output[index] = job->apply(index);
    }
}

void hue_std_parallel_map_indices_u64(void *pool, map_u64 apply,
                                      uint64_t *output, size_t len) {
    struct map_job job = { apply, NULL, output };
    hue_std_parallel_run(pool, len, run_indices, &job);
}

struct zip_job {
    zip_u64 apply;
    const uint64_t *left;
    const uint64_t *right;
    uint64_t *output;
};

static void run_zip(void *context, size_t begin, size_t end) {
    const struct zip_job *job = context;
    for (size_t i = begin; i < end; ++i) {
        job->output[i] = job->apply(job->left[i], job->right[i]);
    }
}

void hue_std_parallel_zip_u64(void *pool, zip_u64 apply, const uint64_t *left, size_t len,
                              const uint64_t *right, size_t right_len,
                              uint64_t *output, size_t output_len) {
    (void)right_len;
    (void)output_len;
    struct zip_job job = { apply, left, right, output };
    hue_std_parallel_run(pool, len, run_zip, &job);
}

typedef uint8_t (*select_u64)(uint64_t);

static size_t block_start(size_t block, size_t count, size_t len) {
    size_t extra = len % count;
    return block * (len / count) + (block < extra ? block : extra);
}

struct selection_job {
    select_u64 keep;
    const uint64_t *input;
    uint64_t *output;
    uint64_t *counts;
    size_t length;
    size_t blocks;
};

static void select_blocks(void *context, size_t begin, size_t end) {
    const struct selection_job *job = context;
    for (size_t block = begin; block < end; ++block) {
        size_t first = block_start(block, job->blocks, job->length);
        size_t last = block_start(block + 1, job->blocks, job->length);
        size_t write = first;
        for (size_t read = first; read < last; ++read) {
            uint64_t value = job->input[read];
            if (job->keep(value) != 0) {
                job->output[write++] = value;
            }
        }
        job->counts[block] = write - first;
    }
}

size_t hue_std_parallel_filter_u64(void *pool, select_u64 keep, const uint64_t *input,
                                   size_t len, uint64_t *counts, size_t count_len,
                                   uint64_t *output, size_t output_len) {
    (void)output_len;
    size_t blocks = len < count_len ? len : count_len;
    struct selection_job job = { keep, input, output, counts, len, blocks };
    hue_std_parallel_run_weighted(pool, blocks, len, select_blocks, &job);
    size_t written = 0;
    for (size_t block = 0; block < blocks; ++block) {
        size_t first = block_start(block, blocks, len);
        size_t count = counts[block];
        if (count != 0 && written != first) {
            memmove(output + written, output + first, count * sizeof(*output));
        }
        written += count;
    }
    return written;
}

// Fixed partition boundaries are independent of the pool or schedule.
// The scalar type is the only difference between the two kernels.
#define DEFINE_REDUCTION(SUFFIX, TYPE) \
    typedef TYPE (*combine_##SUFFIX)(TYPE, TYPE); \
    struct reduce_job_##SUFFIX { \
        combine_##SUFFIX combine; \
        const TYPE *input; \
        TYPE *partials; \
        TYPE identity; \
        size_t length; \
        size_t blocks; \
    }; \
    static void reduce_blocks_##SUFFIX(void *context, size_t begin, size_t end) { \
        const struct reduce_job_##SUFFIX *job = context; \
        for (size_t block = begin; block < end; ++block) { \
            size_t first = block_start(block, job->blocks, job->length); \
            size_t last = block_start(block + 1, job->blocks, job->length); \
            TYPE accumulator = job->identity; \
            for (size_t i = first; i < last; ++i) { \
                accumulator = job->combine(accumulator, job->input[i]); \
            } \
            job->partials[block] = accumulator; \
        } \
    } \
    TYPE hue_std_parallel_reduce_##SUFFIX( \
        void *pool, combine_##SUFFIX combine, TYPE identity, \
        const TYPE *input, size_t len, TYPE *partials, size_t partial_count) { \
        size_t blocks = len < partial_count ? len : partial_count; \
        struct reduce_job_##SUFFIX job = { combine, input, partials, identity, len, blocks }; \
        hue_std_parallel_run_weighted(pool, blocks, len, reduce_blocks_##SUFFIX, &job); \
        TYPE result = identity; \
        for (size_t block = 0; block < blocks; ++block) { \
            result = combine(result, partials[block]); \
        } \
        return result; \
    }

DEFINE_REDUCTION(u64, uint64_t)
DEFINE_REDUCTION(f64, double)
