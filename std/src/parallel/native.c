#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <process.h>
#else
#include <pthread.h>
#endif

typedef uint64_t (*hue_job_u64)(uint64_t);

struct JoinedU64 {
    uint64_t left;
    uint64_t right;
};

_Static_assert(sizeof(struct JoinedU64) == 16, "JoinedU64 size");
_Static_assert(_Alignof(struct JoinedU64) == 8, "JoinedU64 alignment");
_Static_assert(offsetof(struct JoinedU64, right) == 8, "JoinedU64 right offset");

struct worker_job {
    hue_job_u64 compute;
    uint64_t input;
    uint64_t result;
};

#ifdef _WIN32
static unsigned __stdcall run_worker(void *context)
#else
static void *run_worker(void *context)
#endif
{
    struct worker_job *job = context;
    job->result = job->compute(job->input);
    return 0;
}

int32_t hue_std_parallel_join_u64(
    hue_job_u64 left,
    uint64_t left_input,
    hue_job_u64 right,
    uint64_t right_input,
    struct JoinedU64 *output
) {
    struct worker_job job = {left, left_input, 0};
#ifdef _WIN32
    uintptr_t started = _beginthreadex(NULL, 0, run_worker, &job, 0, NULL);
    if (started == 0) {
        return 1;
    }
    HANDLE thread = (HANDLE)started;
#else
    int cancel_state;
    pthread_t thread;
    // pthread_join is a cancellation point. Keep a foreign caller with
    // cancellation enabled from abandoning this stack packet during a join.
    if (pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &cancel_state) != 0) {
        return 1;
    }
    if (pthread_create(&thread, NULL, run_worker, &job) != 0) {
        if (pthread_setcancelstate(cancel_state, NULL) != 0) {
            abort();
        }
        return 1;
    }
#endif
    uint64_t right_result = right(right_input);
    // The private handle is valid and joinable. A platform failure here
    // cannot be propagated through a return with a live stack borrow.
#ifdef _WIN32
    if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(thread)) {
        abort();
    }
#else
    if (pthread_join(thread, NULL) != 0) {
        abort();
    }
#endif
    output->left = job.result;
    output->right = right_result;
#ifndef _WIN32
    if (pthread_setcancelstate(cancel_state, NULL) != 0) {
        abort();
    }
#endif
    return 0;
}
