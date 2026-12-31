#ifndef _WIN32
#ifdef __linux__
#define _GNU_SOURCE
#elif defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#endif

#include "pool.h"
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <process.h>
typedef SRWLOCK PoolLock;
typedef CONDITION_VARIABLE PoolCondition;
typedef HANDLE PoolThread;

static bool sync_init(PoolLock *lock, PoolCondition *ready, PoolCondition *done) {
    InitializeSRWLock(lock);
    InitializeConditionVariable(ready);
    InitializeConditionVariable(done);
    return true;
}

static void sync_destroy(PoolLock *lock, PoolCondition *ready, PoolCondition *done) {
    (void)lock;
    (void)ready;
    (void)done;
}

static void lock_pool(PoolLock *lock) { AcquireSRWLockExclusive(lock); }
static void unlock_pool(PoolLock *lock) { ReleaseSRWLockExclusive(lock); }

static void wait_pool(PoolCondition *condition, PoolLock *lock) {
    if (!SleepConditionVariableSRW(condition, lock, INFINITE, 0)) {
        abort();
    }
}

static void wake_pool(PoolCondition *condition) { WakeAllConditionVariable(condition); }

static void join_worker(PoolThread thread) {
    if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(thread)) {
        abort();
    }
}

static int protect_caller(void) { return 0; }
static void restore_caller(int state) { (void)state; }
static uint32_t available_workers(void) {
    DWORD_PTR allowed, system;
    if (GetProcessAffinityMask(GetCurrentProcess(), &allowed, &system) && allowed != 0) {
        uint32_t count = 0;
        do {
            ++count;
            allowed &= allowed - 1;
        } while (allowed != 0);
        return count;
    }
    return GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
}
#else
#include <pthread.h>
#ifdef __linux__
#include <sched.h>
#endif
#include <unistd.h>
typedef pthread_mutex_t PoolLock;
typedef pthread_cond_t PoolCondition;
typedef pthread_t PoolThread;

static void check_sync(int status) {
    if (status != 0) {
        abort();
    }
}

static bool sync_init(PoolLock *lock, PoolCondition *ready, PoolCondition *done) {
    if (pthread_mutex_init(lock, NULL) != 0) {
        return false;
    }
    if (pthread_cond_init(ready, NULL) != 0) {
        check_sync(pthread_mutex_destroy(lock));
        return false;
    }
    if (pthread_cond_init(done, NULL) != 0) {
        check_sync(pthread_cond_destroy(ready));
        check_sync(pthread_mutex_destroy(lock));
        return false;
    }
    return true;
}

static void sync_destroy(PoolLock *lock, PoolCondition *ready, PoolCondition *done) {
    check_sync(pthread_cond_destroy(done));
    check_sync(pthread_cond_destroy(ready));
    check_sync(pthread_mutex_destroy(lock));
}

static void lock_pool(PoolLock *lock) { check_sync(pthread_mutex_lock(lock)); }
static void unlock_pool(PoolLock *lock) { check_sync(pthread_mutex_unlock(lock)); }

static void wait_pool(PoolCondition *condition, PoolLock *lock) {
    check_sync(pthread_cond_wait(condition, lock));
}

static void wake_pool(PoolCondition *condition) { check_sync(pthread_cond_broadcast(condition)); }
static void join_worker(PoolThread thread) { check_sync(pthread_join(thread, NULL)); }

// Native clients must not abandon a submission with a worker still borrowing
// its context. Hue has no caller cancellation operation.
static int protect_caller(void) {
    int state;
    check_sync(pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &state));
    return state;
}

static void restore_caller(int state) { check_sync(pthread_setcancelstate(state, NULL)); }

static uint32_t available_workers(void) {
#ifdef __linux__
    cpu_set_t allowed;
    if (sched_getaffinity(0, sizeof(allowed), &allowed) == 0) {
        int count = CPU_COUNT(&allowed);
        if (count > 0) {
            return (uint32_t)count;
        }
    }
#endif
    long count = sysconf(_SC_NPROCESSORS_ONLN);
    return count > 0 && (unsigned long)count <= UINT32_MAX ? (uint32_t)count : 1;
}
#endif

struct parallel_pool {
    PoolLock lock;
    PoolCondition ready;
    PoolCondition done;
    size_t min_items;
    uint32_t worker_count;
    uint32_t running;
    bool stopping;
    bool busy;
    size_t generation;
    size_t length;
    size_t chunk;
    _Atomic size_t next;
    hue_parallel_visit visit;
    void *context;
    PoolThread threads[];
};

// Includes callbacks on the submitter. Nested jobs run inline on that same
// thread, including jobs submitted to a different pool.
static _Thread_local bool within_parallel;

static void run_chunks(struct parallel_pool *pool) {
    within_parallel = true;
    for (;;) {
        size_t begin = atomic_load_explicit(&pool->next, memory_order_relaxed);
        size_t end;
        do {
            if (begin >= pool->length) {
                within_parallel = false;
                return;
            }
            size_t remaining = pool->length - begin;
            end = begin + (remaining < pool->chunk ? remaining : pool->chunk);
        } while (!atomic_compare_exchange_weak_explicit(
            &pool->next, &begin, end, memory_order_relaxed, memory_order_relaxed));
        pool->visit(pool->context, begin, end);
    }
}

#ifdef _WIN32
static unsigned __stdcall pool_worker(void *context)
#else
static void *pool_worker(void *context)
#endif
{
    struct parallel_pool *pool = context;
    size_t seen = 0;
    lock_pool(&pool->lock);
    for (;;) {
        while (!pool->stopping && (!pool->busy || pool->generation == seen)) {
            wait_pool(&pool->ready, &pool->lock);
        }
        if (pool->stopping) {
            unlock_pool(&pool->lock);
            return 0;
        }
        seen = pool->generation;
        if (atomic_load_explicit(&pool->next, memory_order_relaxed) >= pool->length) {
            continue;
        }
        ++pool->running;
        unlock_pool(&pool->lock);
        run_chunks(pool);
        lock_pool(&pool->lock);
        if (--pool->running == 0) {
            wake_pool(&pool->done);
        }
    }
}

static bool start_worker(struct parallel_pool *pool, PoolThread *thread) {
#ifdef _WIN32
    uintptr_t handle = _beginthreadex(NULL, 0, pool_worker, pool, 0, NULL);
    *thread = (HANDLE)handle;
    return handle != 0;
#else
    return pthread_create(thread, NULL, pool_worker, pool) == 0;
#endif
}

void hue_std_parallel_pool_close(void *handle) {
    struct parallel_pool *pool = handle;
    int cancel_state = protect_caller();
    lock_pool(&pool->lock);
    pool->stopping = true;
    wake_pool(&pool->ready);
    unlock_pool(&pool->lock);
    for (uint32_t i = 0; i < pool->worker_count; ++i) {
        join_worker(pool->threads[i]);
    }
    sync_destroy(&pool->lock, &pool->ready, &pool->done);
    free(pool);
    restore_caller(cancel_state);
}

void *hue_std_parallel_pool_open(uint32_t workers, size_t min_items) {
    if (workers == 0) {
        workers = available_workers();
        if (workers == 0) {
            workers = 1;
        }
    }
    size_t count = workers - 1;
    if (count > (SIZE_MAX - sizeof(struct parallel_pool)) / sizeof(PoolThread)) {
        return NULL;
    }
    struct parallel_pool *pool = calloc(1, sizeof(*pool) + count * sizeof(PoolThread));
    if (pool == NULL) {
        return NULL;
    }
    if (!sync_init(&pool->lock, &pool->ready, &pool->done)) {
        free(pool);
        return NULL;
    }
    // Small memory-bound jobs lose to wake and join costs. The particle
    // benchmark shows substantially higher wake costs on the POSIX path
    // tested on WSL. Explicitly supplied thresholds take precedence.
#ifdef _WIN32
    size_t default_min = workers <= 4 ? 32768 : (size_t)workers * 8192;
#else
    size_t default_min = (size_t)workers * 32768;
#endif
    pool->min_items = min_items == 0 ? default_min : min_items;
    atomic_init(&pool->next, 0);
    for (; pool->worker_count < count; ++pool->worker_count) {
        if (!start_worker(pool, &pool->threads[pool->worker_count])) {
            hue_std_parallel_pool_close(pool);
            return NULL;
        }
    }
    return pool;
}

void hue_std_parallel_run_weighted(void *handle, size_t len, size_t work_items,
                                   hue_parallel_visit visit, void *context) {
    struct parallel_pool *pool = handle;
    if (len == 0) {
        return;
    }
    if (within_parallel || pool->worker_count == 0 || len < 2 || work_items < pool->min_items) {
        bool previous = within_parallel;
        within_parallel = true;
        visit(context, 0, len);
        within_parallel = previous;
        return;
    }

    // The submitter participates. A few chunks per participant let workers
    // rebalance uneven work without an allocation or one atomic per element.
    size_t goal = ((size_t)pool->worker_count + 1) * 4;
    int cancel_state = protect_caller();
    lock_pool(&pool->lock);
    while (pool->busy) {
        wait_pool(&pool->done, &pool->lock);
    }
    pool->busy = true;
    pool->length = len;
    pool->chunk = len / goal + (len % goal != 0);
    pool->visit = visit;
    pool->context = context;
    atomic_store_explicit(&pool->next, 0, memory_order_relaxed);
    ++pool->generation;
    wake_pool(&pool->ready);
    unlock_pool(&pool->lock);

    run_chunks(pool);
    lock_pool(&pool->lock);
    // An idle worker that did not take work has no borrowed context. Jobs
    // only wait for participants that actually entered the published batch.
    while (pool->running != 0) {
        wait_pool(&pool->done, &pool->lock);
    }
    pool->visit = NULL;
    pool->context = NULL;
    pool->busy = false;
    wake_pool(&pool->done);
    unlock_pool(&pool->lock);
    restore_caller(cancel_state);
}

void hue_std_parallel_run(void *pool, size_t len, hue_parallel_visit visit, void *context) {
    hue_std_parallel_run_weighted(pool, len, len, visit, context);
}
