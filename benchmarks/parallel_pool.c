#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "../std/src/parallel/pool.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
static double now_us(void) {
    LARGE_INTEGER ticks, frequency;
    QueryPerformanceCounter(&ticks);
    QueryPerformanceFrequency(&frequency);
    return (double)ticks.QuadPart * 1e6 / (double)frequency.QuadPart;
}
#else
#include <time.h>
static double now_us(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (double)now.tv_sec * 1e6 + (double)now.tv_nsec / 1e3;
}
#endif

struct particle {
    float x, y, z;
    float vx, vy, vz;
};

// Keep the worker kernel equal between the direct and scheduled paths.
#if defined(__clang__) || defined(__GNUC__)
__attribute__((noinline))
#endif
static void integrate(void *context, size_t begin, size_t end) {
    struct particle *particles = context;
    for (size_t i = begin; i < end; ++i) {
        particles[i].x += particles[i].vx * 0.015625f;
        particles[i].y += particles[i].vy * 0.015625f;
        particles[i].z += particles[i].vz * 0.015625f;
    }
}

static int compare_times(const void *left, const void *right) {
    double a = *(const double *)left;
    double b = *(const double *)right;
    return (a > b) - (a < b);
}

static void measure(uint32_t workers, size_t count) {
    const size_t samples = 9;
    size_t repetitions = (1 << 18) / count;
    if (repetitions > 2048) {
        repetitions = 2048;
    } else if (repetitions < 12) {
        repetitions = 12;
    }
    struct particle *particles = malloc(count * sizeof(*particles));
    void *pool = workers == 0 ? NULL : hue_std_parallel_pool_open(workers, 1);
    if (particles == NULL || (workers != 0 && pool == NULL)) {
        abort();
    }
    double times[9];
    for (size_t sample = 0; sample <= samples; ++sample) {
        for (size_t i = 0; i < count; ++i) {
            float component = (float)(i % 64);
            particles[i] = (struct particle){component, 0, 0, 1, 2, 4};
        }
        double start = now_us();
        for (size_t i = 0; i < repetitions; ++i) {
            if (pool != NULL) {
                hue_std_parallel_run(pool, count, integrate, particles);
            } else {
                integrate(particles, 0, count);
            }
        }
        double elapsed = now_us() - start;
        if (sample != 0) {
            times[sample - 1] = elapsed / (double)repetitions;
        }
        float expected_x = (float)repetitions * 0.015625f;
        for (size_t i = 0; i < count; ++i) {
            if (particles[i].x != (float)(i % 64) + expected_x ||
                particles[i].y != expected_x * 2 ||
                particles[i].z != expected_x * 4) {
                abort();
            }
        }
    }
    qsort(times, samples, sizeof(*times), compare_times);
    printf("%u,%zu,%.3f\n", workers, count, times[samples / 2]);
    fflush(stdout);
    if (pool != NULL) {
        hue_std_parallel_pool_close(pool);
    }
    free(particles);
}

struct nested_job {
    void *pool;
    int *counts;
};

static _Thread_local int *outer_item;

static void visit_nested(void *context, size_t begin, size_t end) {
    int *item = context;
    if (outer_item != item || begin != 0 || end != 2) {
        abort();
    }
    *item += 1;
}

static void run_nested(void *context, size_t begin, size_t end) {
    const struct nested_job *job = context;
    for (size_t i = begin; i < end; ++i) {
        outer_item = &job->counts[i];
        hue_std_parallel_run(job->pool, 2, visit_nested, outer_item);
        outer_item = NULL;
    }
}

static void check_nesting(void) {
    void *first = hue_std_parallel_pool_open(4, 1);
    void *second = hue_std_parallel_pool_open(2, 1);
    if (first == NULL || second == NULL) {
        abort();
    }
    int counts[32] = {0};
    struct nested_job job = {first, counts};
    hue_std_parallel_run(first, 32, run_nested, &job);
    job.pool = second;
    hue_std_parallel_run(first, 32, run_nested, &job);
    for (size_t i = 0; i < 32; ++i) {
        if (counts[i] != 2) {
            abort();
        }
    }
    hue_std_parallel_pool_close(second);
    hue_std_parallel_pool_close(first);
}

int main(void) {
    check_nesting();
    const size_t counts[] = {2, 256, 1024, 4096, 8192, 16384, 32768,
                             65536, 131072, 262144, 1048576};
    const uint32_t workers[] = {0, 1, 2, 4, 8, 16};
    puts("participants,particles,median_us");
    for (size_t i = 0; i < sizeof(counts) / sizeof(*counts); ++i) {
        for (size_t j = 0; j < sizeof(workers) / sizeof(*workers); ++j) {
            measure(workers[j], counts[i]);
        }
    }
}
