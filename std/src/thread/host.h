#ifndef HUE_STD_THREAD_HOST_H
#define HUE_STD_THREAD_HOST_H

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <process.h>
typedef HANDLE native_thread;
#define THREAD_ENTRY unsigned __stdcall
#else
#include <pthread.h>
typedef pthread_t native_thread;
#define THREAD_ENTRY void *
#endif

typedef THREAD_ENTRY (*thread_entry)(void *);

static inline bool start_thread(native_thread *thread, thread_entry run, void *context) {
#ifdef _WIN32
    uintptr_t started = _beginthreadex(NULL, 0, run, context, 0, NULL);
    if (!started) {
        return false;
    }
    *thread = (HANDLE)started;
    return true;
#else
    return pthread_create(thread, NULL, run, context) == 0;
#endif
}

static inline void join_thread(native_thread thread) {
#ifdef _WIN32
    if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(thread)) {
        abort();
    }
#else
    if (pthread_join(thread, NULL) != 0) {
        abort();
    }
#endif
}

static inline int disable_cancellation(void) {
#ifdef _WIN32
    return 0;
#else
    int saved;
    if (pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &saved) != 0) {
        abort();
    }
    return saved;
#endif
}

static inline void restore_cancellation(int saved) {
#ifdef _WIN32
    (void)saved;
#else
    if (pthread_setcancelstate(saved, NULL) != 0) {
        abort();
    }
#endif
}

#endif
