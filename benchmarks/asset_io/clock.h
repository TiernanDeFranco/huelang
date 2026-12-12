#ifndef HUE_BENCH_CLOCK_H
#define HUE_BENCH_CLOCK_H
#include <stdint.h>
#ifdef _WIN32
#include <windows.h>
#include <psapi.h>
static uint64_t ticks(void) {
    LARGE_INTEGER now, frequency;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&frequency);
    return (uint64_t)((double)now.QuadPart * 1000000000.0 / (double)frequency.QuadPart);
}
static uint64_t peak_kib(void) {
    PROCESS_MEMORY_COUNTERS memory = {0};
    memory.cb = sizeof(memory);
    return K32GetProcessMemoryInfo(GetCurrentProcess(), &memory, sizeof(memory))
        ? memory.PeakWorkingSetSize / 1024 : 0;
}
#else
#include <sys/resource.h>
#include <time.h>
static uint64_t ticks(void) {
    struct timespec now;
    timespec_get(&now, TIME_UTC);
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
}
static uint64_t peak_kib(void) {
    struct rusage usage;
    return getrusage(RUSAGE_SELF, &usage) == 0 ? (uint64_t)usage.ru_maxrss : 0;
}
#endif
#endif
