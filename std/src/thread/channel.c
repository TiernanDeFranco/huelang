#include "host.h"

struct channel_u64 {
#ifdef _WIN32
    SRWLOCK lock;
    CONDITION_VARIABLE changed;
#else
    pthread_mutex_t lock;
    pthread_cond_t changed;
#endif
    native_thread thread;
    uint64_t (*worker)(uint64_t);
    size_t capacity;
    size_t sent;
    size_t processed;
    size_t received;
    size_t outstanding;
    size_t ready;
    bool closing;
    uint64_t items[];
};

static bool init_sync(struct channel_u64 *channel) {
#ifdef _WIN32
    InitializeSRWLock(&channel->lock);
    InitializeConditionVariable(&channel->changed);
#else
    if (pthread_mutex_init(&channel->lock, NULL) != 0) {
        return false;
    }
    if (pthread_cond_init(&channel->changed, NULL) != 0) {
        if (pthread_mutex_destroy(&channel->lock) != 0) {
            abort();
        }
        return false;
    }
#endif
    return true;
}

static void destroy_sync(struct channel_u64 *channel) {
#ifdef _WIN32
    (void)channel;
#else
    if (pthread_cond_destroy(&channel->changed) != 0 || pthread_mutex_destroy(&channel->lock) != 0) {
        abort();
    }
#endif
}

static void enter(struct channel_u64 *channel) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&channel->lock);
#else
    if (pthread_mutex_lock(&channel->lock) != 0) {
        abort();
    }
#endif
}

static void leave(struct channel_u64 *channel) {
#ifdef _WIN32
    ReleaseSRWLockExclusive(&channel->lock);
#else
    if (pthread_mutex_unlock(&channel->lock) != 0) {
        abort();
    }
#endif
}

static void wait_for_change(struct channel_u64 *channel) {
#ifdef _WIN32
    if (!SleepConditionVariableSRW(&channel->changed, &channel->lock, INFINITE, 0)) {
        abort();
    }
#else
    if (pthread_cond_wait(&channel->changed, &channel->lock) != 0) {
        abort();
    }
#endif
}

static void publish_change(struct channel_u64 *channel) {
#ifdef _WIN32
    WakeAllConditionVariable(&channel->changed);
#else
    if (pthread_cond_broadcast(&channel->changed) != 0) {
        abort();
    }
#endif
}

static size_t advance(size_t index, size_t capacity) {
    return index + 1 == capacity ? 0 : index + 1;
}

static THREAD_ENTRY run_channel(void *opaque) {
    struct channel_u64 *channel = opaque;
    enter(channel);
    while (!channel->closing) {
        if (channel->outstanding == channel->ready) {
            wait_for_change(channel);
            continue;
        }
        size_t index = channel->processed;
        uint64_t input = channel->items[index];
        leave(channel);
        uint64_t result = channel->worker(input);
        enter(channel);
        channel->items[index] = result;
        channel->processed = advance(index, channel->capacity);
        ++channel->ready;
        publish_change(channel);
    }
    leave(channel);
    return 0;
}

void *hue_std_channel_open_u64(uint64_t (*worker)(uint64_t), uint64_t capacity) {
    if (capacity == 0 || capacity > (SIZE_MAX - sizeof(struct channel_u64)) / sizeof(uint64_t)) {
        return NULL;
    }
    struct channel_u64 *channel = malloc(sizeof(*channel) + capacity * sizeof(uint64_t));
    if (!channel) {
        return NULL;
    }
    channel->worker = worker;
    channel->capacity = capacity;
    channel->sent = channel->processed = channel->received = 0;
    channel->outstanding = channel->ready = 0;
    channel->closing = false;
    if (!init_sync(channel)) {
        free(channel);
        return NULL;
    }
    if (!start_thread(&channel->thread, run_channel, channel)) {
        destroy_sync(channel);
        free(channel);
        return NULL;
    }
    return channel;
}

uint8_t hue_std_channel_try_send_u64(void *opaque, uint64_t input) {
    struct channel_u64 *channel = opaque;
    enter(channel);
    bool space = channel->outstanding < channel->capacity;
    if (space) {
        channel->items[channel->sent] = input;
        channel->sent = advance(channel->sent, channel->capacity);
        ++channel->outstanding;
        publish_change(channel);
    }
    leave(channel);
    return space;
}

static uint8_t receive(struct channel_u64 *channel, uint64_t *output, bool wait) {
    int saved = disable_cancellation();
    enter(channel);
    while (wait && channel->outstanding != 0 && channel->ready == 0) {
        wait_for_change(channel);
    }
    bool ready = channel->ready != 0;
    if (ready) {
        *output = channel->items[channel->received];
        channel->received = advance(channel->received, channel->capacity);
        --channel->ready;
        --channel->outstanding;
    }
    leave(channel);
    restore_cancellation(saved);
    return ready;
}

uint8_t hue_std_channel_try_receive_u64(void *opaque, uint64_t *output) {
    return receive(opaque, output, false);
}

uint8_t hue_std_channel_receive_u64(void *opaque, uint64_t *output) {
    return receive(opaque, output, true);
}

void hue_std_channel_close(void *opaque) {
    struct channel_u64 *channel = opaque;
    int saved = disable_cancellation();
    enter(channel);
    channel->closing = true;
    publish_change(channel);
    leave(channel);
    join_thread(channel->thread);
    destroy_sync(channel);
    free(channel);
    restore_cancellation(saved);
}
