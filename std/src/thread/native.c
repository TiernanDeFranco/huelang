#include "host.h"

typedef uint64_t (*thread_job)(uint64_t);

struct thread_result {
    thread_job compute;
    uint64_t input;
    uint64_t result;
    int joined;
    native_thread thread;
};

static THREAD_ENTRY run_job(void *opaque) {
    struct thread_result *job = opaque;
    job->result = job->compute(job->input);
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
    if (start_thread(&job->thread, run_job, job)) {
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
