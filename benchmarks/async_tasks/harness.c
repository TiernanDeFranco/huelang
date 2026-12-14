#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#endif

static double now_ns(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    if (!QueryPerformanceCounter(&ticks) || !QueryPerformanceFrequency(&frequency)) {
        abort();
    }
    return (double)ticks.QuadPart * 1e9 / (double)frequency.QuadPart;
#else
    struct timespec stamp;
    if (clock_gettime(CLOCK_MONOTONIC, &stamp) != 0) {
        abort();
    }
    return (double)stamp.tv_sec * 1e9 + (double)stamp.tv_nsec;
#endif
}

int32_t bench_steps(uint64_t (*step)(uint64_t), uint32_t count) {
    uint64_t checksum = 0;
    double start = now_ns();
    for (uint32_t i = 0; i < count; ++i) {
        checksum += step(i);
    }
    double elapsed = now_ns() - start;
    printf("%.3f %" PRIu64 "\n", elapsed / count, checksum);
    return 0;
}

