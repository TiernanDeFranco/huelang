#ifndef HUE_THREAD_IDENTITY_H
#define HUE_THREAD_IDENTITY_H
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include "host.h"
#include <string.h>

/* An identity for the lifetime of a hosted thread, not a resource handle. */
static inline uint64_t worker_identity(native_thread thread) {
#ifdef _WIN32
    return GetThreadId(thread);
#else
    return (uint64_t)(uintptr_t)thread;
#endif
}

static inline uint8_t name_worker(native_thread thread, const uint8_t *text, uint64_t len) {
    if (!len || len > 63 || memchr(text, 0, (size_t)len))
        return 0;
#ifdef _WIN32
    typedef HRESULT (WINAPI *set_description)(HANDLE, PCWSTR);
    set_description describe = (set_description)(void *)GetProcAddress(
        GetModuleHandleW(L"kernel32.dll"), "SetThreadDescription");
    WCHAR name[64];
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)text,
                                (int)len, name, 63);
    if (!describe || !n)
        return 0;
    name[n] = 0;
    return SUCCEEDED(describe(thread, name));
#elif defined(__linux__)
    if (len > 15)
        return 0;
    char name[16];
    memcpy(name, text, (size_t)len);
    name[len] = 0;
    return pthread_setname_np(thread, name) == 0;
#else
    (void)thread;
    return 0;
#endif
}
#endif
