/* Hosted clocks and thread sleep. Out parameters are written only on success. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#include <errno.h>
#endif

#define HUE_NANOS_PER_SECOND UINT64_C(1000000000)

double hue_os_nanos_as_f64(uint64_t nanos) {
    return (double)nanos;
}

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

#define HUE_MILLIS_PER_SECOND UINT64_C(1000)
#define HUE_FILETIME_UNIX_EPOCH UINT64_C(116444736000000000)

static uint8_t combine_millis(uint64_t seconds, uint64_t millis, uint64_t *out) {
    if (millis >= HUE_MILLIS_PER_SECOND ||
        seconds > (UINT64_MAX - millis) / HUE_MILLIS_PER_SECOND) return 0;
    *out = seconds * HUE_MILLIS_PER_SECOND + millis;
    return 1;
}

#ifdef _WIN32
static uint8_t filetime_to_unix_millis(uint64_t ticks, uint64_t *out) {
    if (ticks < HUE_FILETIME_UNIX_EPOCH) return 0;
    const uint64_t elapsed = ticks - HUE_FILETIME_UNIX_EPOCH;
    return combine_millis(elapsed / UINT64_C(10000000),
                          (elapsed % UINT64_C(10000000)) / UINT64_C(10000), out);
}
#endif

uint8_t hue_os_unix_millis(uint64_t *out) {
#ifdef _WIN32
    FILETIME now;
    GetSystemTimeAsFileTime(&now);
    const uint64_t ticks = ((uint64_t)now.dwHighDateTime << 32) | (uint64_t)now.dwLowDateTime;
    return filetime_to_unix_millis(ticks, out);
#else
    struct timespec now;
    if (clock_gettime(CLOCK_REALTIME, &now) != 0 || now.tv_sec < 0 ||
        now.tv_nsec < 0 || (uint64_t)now.tv_nsec >= HUE_NANOS_PER_SECOND) return 0;
    return combine_millis((uint64_t)now.tv_sec, (uint64_t)now.tv_nsec / UINT64_C(1000000), out);
#endif
}

uint8_t hue_os_sleep_millis(uint32_t millis) {
    /* UINT32_MAX is INFINITE on Windows, and is deliberately invalid on all hosts. */
    if (millis == UINT32_MAX) return 0;
    if (millis == 0) return 1;
#ifdef _WIN32
    Sleep((DWORD)millis);
    return 1;
#else
    struct timespec request = { (time_t)(millis / 1000), (long)(millis % 1000) * 1000000L };
    struct timespec remaining;
    while (nanosleep(&request, &remaining) != 0) {
        if (errno != EINTR) return 0;
        request = remaining;
    }
    return 1;
#endif
}
