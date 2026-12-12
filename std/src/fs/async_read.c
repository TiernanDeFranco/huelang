#include "../thread/host.h"
#include <stdatomic.h>
#include <string.h>

void *hue_fs_open(const char *path, int32_t buffered, int32_t *status);
uint64_t hue_fs_read_all_into(void *file, uint8_t *out, uint64_t capacity, int32_t *status);
void hue_fs_close(void *file);

/* 0 through 7 are the portable std::fs status range. */
enum {
    FS_NO_MEMORY = 4,
    FS_IO_FAILURE = 5,
    FS_CAPACITY_EXCEEDED = 6,
    ASYNC_PENDING = 8,
    ASYNC_CANCELLED = 9,
    ASYNC_DESTINATION_TOO_SMALL = 10
};

enum read_state { READING, CANCEL_REQUESTED, COMPLETE, CANCELLED };

struct async_read {
    native_thread thread;
    void *file;
    uint64_t capacity;
    _Atomic enum read_state state;
    uint64_t bytes;
    int32_t status;
    uint8_t data[];
};

static THREAD_ENTRY read_file(void *context) {
    struct async_read *read = context;
    if (atomic_load_explicit(&read->state, memory_order_relaxed) == READING) {
        read->bytes = hue_fs_read_all_into(read->file, read->data, read->capacity, &read->status);
    }
    hue_fs_close(read->file);

    // Cancellation and completion compete for the same state. A successful
    // cancellation request stays pending until the worker publishes here.
    enum read_state expected = READING;
    if (!atomic_compare_exchange_strong_explicit(&read->state, &expected, COMPLETE,
                                                 memory_order_release, memory_order_relaxed)) {
        atomic_store_explicit(&read->state, CANCELLED, memory_order_release);
    }
    return 0;
}

void *hue_fs_async_start_read(const char *path, uint64_t capacity, int32_t *status) {
    if (capacity > SIZE_MAX - sizeof(struct async_read)) {
        *status = FS_CAPACITY_EXCEEDED;
        return NULL;
    }
    void *file = hue_fs_open(path, 1, status);
    if (!file) {
        return NULL;
    }
    struct async_read *read = malloc(sizeof(*read) + (size_t)capacity);
    if (!read) {
        hue_fs_close(file);
        *status = FS_NO_MEMORY;
        return NULL;
    }
    read->file = file;
    read->capacity = capacity;
    atomic_init(&read->state, READING);
    if (!start_thread(&read->thread, read_file, read)) {
        hue_fs_close(file);
        free(read);
        *status = FS_IO_FAILURE;
        return NULL;
    }
    return read;
}

uint64_t hue_fs_async_poll_read(void *handle, uint8_t *out, uint64_t capacity, int32_t *status) {
    const struct async_read *read = handle;
    enum read_state state = atomic_load_explicit(&read->state, memory_order_acquire);
    if (state == COMPLETE) {
        if (read->bytes > capacity) {
            *status = ASYNC_DESTINATION_TOO_SMALL;
            return 0;
        }
        if (read->bytes) {
            memcpy(out, read->data, (size_t)read->bytes);
        }
        *status = read->status;
        return read->bytes;
    }
    *status = state == CANCELLED ? ASYNC_CANCELLED : ASYNC_PENDING;
    return 0;
}

uint8_t hue_fs_async_request_cancel(void *handle) {
    struct async_read *read = handle;
    enum read_state expected = READING;
    return atomic_compare_exchange_strong_explicit(&read->state, &expected, CANCEL_REQUESTED,
                                                    memory_order_relaxed, memory_order_relaxed);
}

void hue_fs_async_close_read(void *handle) {
    struct async_read *read = handle;
    int saved = disable_cancellation();
    hue_fs_async_request_cancel(read);
    join_thread(read->thread);
    free(read);
    restore_cancellation(saved);
}
