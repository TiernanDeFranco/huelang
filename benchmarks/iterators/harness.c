#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#endif

static double now_ns(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    QueryPerformanceCounter(&ticks);
    QueryPerformanceFrequency(&frequency);
    return (double)ticks.QuadPart * 1e9 / (double)frequency.QuadPart;
#else
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return (double)time.tv_sec * 1e9 + (double)time.tv_nsec;
#endif
}

int run_steps(double (*update)(double, double, double)) {
    const int count = 1000000;
    double checksum = 0.0;
    double start = now_ns();
    for (int i = 0; i < count; ++i) {
        double velocity = 0.125 * (i % 32);
        double damping = 0.98 - 0.001 * (i % 4);
        checksum += update(0.0, velocity, damping);
    }
    printf("%.3f %.17g\n", (now_ns() - start) / count, checksum);
    return 0;
}

