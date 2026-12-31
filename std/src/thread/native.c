#include "identity.h"
#include <stdatomic.h>

typedef uint64_t (*thread_job)(uint64_t);

struct thread_result {
    thread_job compute;
    uint64_t input;
    uint64_t result;
    uint64_t id;
    atomic_bool ready;
    int joined;
    native_thread thread;
};

static THREAD_ENTRY run_job(void *opaque) {
    struct thread_result *job = opaque;
    job->result = job->compute(job->input);
    atomic_store_explicit(&job->ready, true, memory_order_release);
    return 0;
}

void *hue_std_thread_start_u64(thread_job compute, uint64_t input) {
    struct thread_result *job = malloc(sizeof(*job));
    if (!job) {
        return NULL;
    }
    job->compute = compute;
    job->input = input;
    job->joined = 0;
    atomic_init(&job->ready, false);
    if (start_thread(&job->thread, run_job, job)) {
        job->id = worker_identity(job->thread);
        return job;
    }
    free(job);
    return NULL;
}

static void finish(struct thread_result *job) {
    if (job->joined) {
        return;
    }
    join_thread(job->thread);
    job->joined = 1;
}

uint64_t hue_std_thread_wait_u64(void *opaque) {
    struct thread_result *job = opaque;
    int saved = disable_cancellation();
    finish(job);
    uint64_t result = job->result;
    restore_cancellation(saved);
    return result;
}

void hue_std_thread_close(void *opaque) {
    int saved = disable_cancellation();
    finish(opaque);
    free(opaque);
    restore_cancellation(saved);
}

uint64_t hue_std_thread_current_id(void) {
#ifdef _WIN32
    return GetCurrentThreadId();
#else
    return worker_identity(pthread_self());
#endif
}

uint64_t hue_std_thread_worker_id(void *opaque) {
    return ((struct thread_result *)opaque)->id;
}

uint8_t hue_std_thread_set_name(void *opaque, const uint8_t *name, uint64_t len) {
    struct thread_result *job = opaque;
    return !job->joined && name_worker(job->thread, name, len);
}

uint8_t hue_std_thread_try_result_u64(void *opaque, uint64_t *output) {
    struct thread_result *job = opaque;
    if (!atomic_load_explicit(&job->ready, memory_order_acquire))
        return 0;
    *output = job->result;
    return 1;
}
