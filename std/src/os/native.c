/* Hosted monotonic clock. The out parameter is written only on success. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#endif

#define HUE_NANOS_PER_SECOND UINT64_C(1000000000)

static uint8_t combine_nanos(uint64_t seconds, uint64_t nanos, uint64_t *out) {
    if (nanos >= HUE_NANOS_PER_SECOND ||
        seconds > (UINT64_MAX - nanos) / HUE_NANOS_PER_SECOND) return 0;
    *out = seconds * HUE_NANOS_PER_SECOND + nanos;
    return 1;
}

uint8_t hue_os_monotonic_nanos(uint64_t *out) {
#ifdef _WIN32
    LARGE_INTEGER counter, frequency;
    if (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart <= 0 ||
        !QueryPerformanceCounter(&counter) || counter.QuadPart < 0) return 0;
    const uint64_t ticks = (uint64_t)counter.QuadPart;
    const uint64_t hz = (uint64_t)frequency.QuadPart;
    const uint64_t remainder = ticks % hz;
    if (remainder > UINT64_MAX / HUE_NANOS_PER_SECOND) return 0;
    return combine_nanos(ticks / hz, remainder * HUE_NANOS_PER_SECOND / hz, out);
#else
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0 || now.tv_sec < 0 || now.tv_nsec < 0) return 0;
    return combine_nanos((uint64_t)now.tv_sec, (uint64_t)now.tv_nsec, out);
#endif
}
