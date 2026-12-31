#include "identity.h"
#include <errno.h>
#include "channel.h"

/* Bounded ordered messages are independent of the latest-value slot. */
struct mailbox {
    uint64_t data[32];
    unsigned head, count, reserved;
};
typedef uint64_t (*block_fn)(uint64_t);
typedef uint64_t (*block_copy_fn)(const void *);
#define INLINE_BLOCK_BYTES 128u
struct queued_block {
    block_fn run;
    block_copy_fn copy;
    uint64_t destination;
    uint64_t input;
    size_t size;
    void *payload;
    _Alignas(16) unsigned char inline_payload[INLINE_BLOCK_BYTES];
};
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
    hue_context_job stateful;
    void *context;
    size_t capacity;
    size_t sent;
    size_t processed;
    size_t received;
    size_t outstanding;
    size_t ready;
    bool closing;
    /* Optional named worker. The registry never owns the channel. */
    struct channel_u64 *next;
    uint64_t key;
    char name[64];
    uint64_t latest;
    bool published;
    bool snapshots;
    bool managed, detaching, host;
    uint64_t submitted, completed;
    size_t waiters;
    struct mailbox inbox;
    struct queued_block *blocks;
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

static void deliver(uint64_t key, uint64_t result);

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
        struct queued_block job = channel->blocks ? channel->blocks[index]
                                                   : (struct queued_block){.run = channel->worker};
        leave(channel);
        uint64_t result;
        if (job.copy) {
            const void *payload = job.payload ? job.payload : job.inline_payload;
            result = job.copy(payload);
            free(job.payload);
        } else {
            result = job.run ? job.run(input) : input;
        }
        /* A host command is the only slot without a user callback on a
           host-owned channel. Public blocks never receive the context. */
        bool command = channel->host && !job.run && !job.copy;
        if (channel->stateful && (!channel->host || command))
            result = channel->stateful(channel->context, result);
        /* Publish before signaling completion. Never invert registry -> channel. */
        if (job.destination) deliver(job.destination, result);
        enter(channel);
        channel->items[index] = result;
        channel->processed = advance(index, channel->capacity);
        if (channel->snapshots) {
            if (!command) {
                channel->latest = result;
                channel->published = true;
            }
            --channel->outstanding;
            ++channel->completed;
            if (channel->waiters) publish_change(channel);
        } else {
            ++channel->ready;
            publish_change(channel);
        }
    }
    leave(channel);
    return 0;
}

static void *open_channel(uint64_t (*worker)(uint64_t), hue_context_job stateful,
                          void *context, uint64_t capacity, bool snapshots) {
    if (capacity == 0 || capacity > (SIZE_MAX - sizeof(struct channel_u64)) / sizeof(uint64_t)) {
        return NULL;
    }
    struct channel_u64 *channel = malloc(sizeof(*channel) + capacity * sizeof(uint64_t));
    if (!channel) {
        return NULL;
    }
    channel->worker = worker;
    channel->stateful = stateful;
    channel->context = context;
    channel->capacity = capacity;
    channel->sent = channel->processed = channel->received = 0;
    channel->outstanding = channel->ready = 0;
    channel->closing = false;
    channel->published = false;
    channel->key = 0;
    channel->snapshots = snapshots;
    channel->managed = channel->detaching = channel->host = false;
    channel->submitted = channel->completed = channel->waiters = 0;
    channel->inbox.head = channel->inbox.count = channel->inbox.reserved = 0;
    channel->blocks = NULL;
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

void *hue_std_channel_open_u64(uint64_t (*worker)(uint64_t), uint64_t capacity) {
    return worker ? open_channel(worker, NULL, NULL, capacity, false) : NULL;
}

void *hue_std_channel_open_context(hue_context_job worker, void *context, uint64_t capacity) {
    return worker ? open_channel(NULL, worker, context, capacity, false) : NULL;
}

static bool try_enter(struct channel_u64 *channel) {
#ifdef _WIN32
    return TryAcquireSRWLockExclusive(&channel->lock) != 0;
#else
    int status = pthread_mutex_trylock(&channel->lock);
    if (status != 0 && status != EBUSY)
        abort();
    return status == 0;
#endif
}

static uint8_t send_locked(struct channel_u64 *channel, uint64_t input, uint64_t destination, block_fn block) {
    bool space = channel->outstanding < channel->capacity - (channel->host && block != NULL) &&
                 (!channel->managed || ((block || channel->worker) && !channel->detaching)) &&
                 (!channel->snapshots || channel->submitted != UINT64_MAX);
    if (space) {
        if (channel->blocks)
            channel->blocks[channel->sent] = (struct queued_block){
                .run = block ? block : channel->worker, .destination = destination};
        channel->items[channel->sent] = input;
        channel->sent = advance(channel->sent, channel->capacity);
        ++channel->outstanding;
        if (channel->snapshots) ++channel->submitted;
        publish_change(channel);
    }
    leave(channel);
    return space;
}

/* Copy a verified C-layout value into the bounded job before publishing it.
   Small values stay in the ring slot. Larger values use one owned allocation
   and are freed by the worker after the callback returns. */
static uint8_t send_copy_locked(struct channel_u64 *channel, block_copy_fn block,
                                const void *input, uint64_t size) {
    bool space = block && input && size && size <= SIZE_MAX &&
                 channel->outstanding < channel->capacity - channel->host &&
                 channel->blocks && (!channel->managed || (!channel->detaching)) &&
                 (!channel->snapshots || channel->submitted != UINT64_MAX);
    if (!space) {
        leave(channel);
        return 0;
    }
    struct queued_block *slot = &channel->blocks[channel->sent];
    void *payload = NULL;
    if (size > INLINE_BLOCK_BYTES) {
        payload = malloc((size_t)size);
        if (!payload) {
            leave(channel);
            return 0;
        }
        memcpy(payload, input, (size_t)size);
    }
    *slot = (struct queued_block){
        .copy = block, .size = (size_t)size, .payload = payload};
    if (size <= INLINE_BLOCK_BYTES)
        memcpy(slot->inline_payload, input, (size_t)size);
    channel->sent = advance(channel->sent, channel->capacity);
    ++channel->outstanding;
    if (channel->snapshots) ++channel->submitted;
    publish_change(channel);
    leave(channel);
    return 1;
}

/* Keep one extra slot for the host. A full public queue must never force
   an engine to drop its tick or run a second solver on the calling thread. */
void *hue_std_thread_host(hue_context_job worker, void *context, uint64_t public_capacity) {
    if (!worker || public_capacity >= SIZE_MAX / sizeof(struct queued_block)) return NULL;
    struct channel_u64 *c = open_channel(NULL, worker, context, public_capacity + 1, true);
    if (!c) return NULL;
    c->blocks = calloc(c->capacity, sizeof(*c->blocks));
    if (!c->blocks) {
        hue_std_channel_close(c);
        return NULL;
    }
    c->host = true;
    return c;
}

uint64_t hue_std_thread_host_post(void *opaque, uint64_t input) {
    struct channel_u64 *c = opaque;
    enter(c);
    uint64_t ticket = c->submitted + 1;
    return send_locked(c, input, 0, NULL) ? ticket : 0;
}

uint64_t hue_std_thread_host_try_post(void *opaque, uint64_t input) {
    struct channel_u64 *c = opaque;
    if (!try_enter(c)) return 0;
    uint64_t ticket = c->submitted + 1;
    return send_locked(c, input, 0, NULL) ? ticket : 0;
}

uint8_t hue_std_thread_host_wait(void *opaque, uint64_t ticket) {
    struct channel_u64 *c = opaque;
    int saved = disable_cancellation();
    enter(c);
    if (!ticket || ticket > c->submitted) {
        leave(c);
        restore_cancellation(saved);
        return 0;
    }
    ++c->waiters;
    while (c->completed < ticket) wait_for_change(c);
    --c->waiters;
    leave(c);
    restore_cancellation(saved);
    return 1;
}

uint8_t hue_std_channel_try_send_u64(void *opaque, uint64_t input) {
    enter(opaque);
    return send_locked(opaque, input, 0, NULL);
}

uint8_t hue_std_channel_try_submit_u64(void *opaque, uint64_t input) {
    return try_enter(opaque) ? send_locked(opaque, input, 0, NULL) : 0;
}

uint8_t hue_std_channel_try_latest_u64(void *opaque, uint64_t *output) {
    struct channel_u64 *channel = opaque;
    if (!try_enter(channel))
        return 0;
    bool ready = channel->ready != 0;
    if (ready) {
        /* processed points just past the completed prefix, even on wrap.
           Do not consume the in-flight input or queued work behind it. */
        size_t last = channel->processed ? channel->processed - 1 : channel->capacity - 1;
        *output = channel->items[last];
        channel->received = channel->processed;
        channel->outstanding -= channel->ready;
        channel->ready = 0;
    }
    leave(channel);
    return ready;
}

uint64_t hue_std_channel_worker_id(void *opaque) {
    return worker_identity(((struct channel_u64 *)opaque)->thread);
}

uint8_t hue_std_channel_set_name(void *opaque, const uint8_t *name, uint64_t len) {
    return name_worker(((struct channel_u64 *)opaque)->thread, name, len);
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

/* Registry lock precedes the channel lock. Worker execution never acquires
   the registry. A lookup holds it until the last access to the channel. */
#ifdef _WIN32
static SRWLOCK registry = SRWLOCK_INIT;
static void registry_lock(void) { AcquireSRWLockExclusive(&registry); }
static bool registry_try(void) { return TryAcquireSRWLockExclusive(&registry) != 0; }
static void registry_unlock(void) { ReleaseSRWLockExclusive(&registry); }
#else
static pthread_mutex_t registry = PTHREAD_MUTEX_INITIALIZER;
static void registry_lock(void) { if (pthread_mutex_lock(&registry)) abort(); }
static bool registry_try(void) {
    int rc = pthread_mutex_trylock(&registry);
    if (rc != 0 && rc != EBUSY) abort();
    return rc == 0;
}
static void registry_unlock(void) { if (pthread_mutex_unlock(&registry)) abort(); }
#endif

static struct channel_u64 *named;
/* Key one is the process main mailbox. It never starts another OS thread. */
static uint64_t last_key = 1;
static struct mailbox main_inbox;
static bool main_published;
static uint64_t main_latest;

static bool is_main(const uint8_t *name, uint64_t len) {
    return len == 4 && !memcmp(name, "Main", 4);
}

void *hue_std_thread_launch(uint64_t (*worker)(uint64_t), uint64_t capacity) {
    return worker ? open_channel(worker, NULL, NULL, capacity, true) : NULL;
}

/* Names are copied once. Registration and lookup are setup operations. */
uint64_t hue_std_thread_bind(void *opaque, const uint8_t *name, uint64_t len) {
    struct channel_u64 *c = opaque;
    if (is_main(name, len) || !c->snapshots || !len || len >= sizeof(c->name) || memchr(name, 0, (size_t)len))
        return 0;
    registry_lock();
    bool unique = !c->key && last_key != UINT64_MAX;
    for (struct channel_u64 *p = named; unique && p; p = p->next)
        unique = strlen(p->name) != len || memcmp(name, p->name, (size_t)len) != 0;
    if (unique) {
        memcpy(c->name, name, (size_t)len);
        c->name[len] = 0;
        c->key = ++last_key;
        c->next = named;
        named = c;
    }
    if (unique) name_worker(c->thread, name, len);
    uint64_t key = unique ? c->key : 0;
    registry_unlock();
    return key;
}

static uint64_t find_thread(const uint8_t *name, uint64_t len, bool wait) {
    if (is_main(name, len)) return 1;
    if (!len || len > 63) return 0;
    if (wait) registry_lock();
    else if (!registry_try()) return 0;
    uint64_t key = 0;
    for (struct channel_u64 *p = named; p; p = p->next) {
        if (strlen(p->name) == len && !memcmp(name, p->name, (size_t)len)) {
            key = p->key;
            break;
        }
    }
    registry_unlock();
    return key;
}

uint64_t hue_std_thread_find(const uint8_t *name, uint64_t len) {
    return find_thread(name, len, true);
}

uint64_t hue_std_thread_try_find(const uint8_t *name, uint64_t len) {
    return find_thread(name, len, false);
}

static struct channel_u64 *by_key(uint64_t key) {
    for (struct channel_u64 *p = named; p; p = p->next)
        if (p->key == key) return p;
    return NULL;
}

uint8_t hue_std_thread_peek(uint64_t key, uint64_t *output) {
    if (!registry_try()) return 0;
    struct channel_u64 *c = by_key(key);
    bool ready = key == 1 && main_published;
    if (ready) *output = main_latest;
    if (c && try_enter(c)) {
        ready = c->published;
        if (ready) *output = c->latest;
        leave(c);
    }
    registry_unlock();
    return ready;
}

uint8_t hue_std_thread_submit(uint64_t key, uint64_t input) {
    if (!registry_try()) return 0;
    struct channel_u64 *c = by_key(key);
    bool sent = c && !c->stateful && try_enter(c) && send_locked(c, input, 0, NULL);
    registry_unlock();
    return sent;
}

static void unregister_worker(struct channel_u64 *c) {
    if (!c->key) return;
    registry_lock();
    struct channel_u64 **link = &named;
    while (*link != c) link = &(*link)->next;
    *link = c->next;
    registry_unlock();
}

void hue_std_channel_close(void *opaque) {
    struct channel_u64 *channel = opaque;
    int saved = disable_cancellation();
    unregister_worker(channel);
    enter(channel);
    /* Named native services drain accepted commands before returning the
       context. Unregistration above prevents any new block submissions. */
    if (channel->snapshots && (channel->stateful || channel->blocks)) {
        ++channel->waiters;
        while (channel->outstanding) wait_for_change(channel);
        --channel->waiters;
    }
    channel->closing = true;
    publish_change(channel);
    while (channel->waiters) wait_for_change(channel);
    leave(channel);
    join_thread(channel->thread);
    destroy_sync(channel);
    free(channel->blocks);
    free(channel);
    restore_cancellation(saved);
}

void hue_std_thread_shutdown(void *opaque) {
    hue_std_channel_close(opaque);
}

/* The owner may stop an idle thread. A live callback lease prevents stop
   from removing the channel while verified code may be running on it. */
uint64_t hue_std_thread_create(const uint8_t *name, uint64_t len, uint64_t capacity) {
    struct channel_u64 *c = open_channel(NULL, NULL, NULL, capacity, true);
    if (!c) return 0;
    c->blocks = calloc((size_t)capacity, sizeof(*c->blocks));
    if (!c->blocks) {
        hue_std_channel_close(c);
        return 0;
    }
    c->managed = true;
    uint64_t key = hue_std_thread_bind(c, name, len);
    if (!key) hue_std_channel_close(c);
    return key;
}

void *hue_std_thread_attach(uint64_t key, uint64_t (*worker)(uint64_t)) {
    registry_lock();
    struct channel_u64 *c = by_key(key);
    bool attached = false;
    if (c && c->managed && worker) {
        enter(c);
        if (!c->worker && !c->detaching && !c->outstanding) {
            c->worker = worker;
            c->published = false;
            attached = true;
        }
        leave(c);
    }
    registry_unlock();
    return attached ? c : NULL;
}

void hue_std_thread_detach(void *opaque) {
    struct channel_u64 *c = opaque;
    int saved = disable_cancellation();
    enter(c);
    c->detaching = true;
    ++c->waiters;
    while (c->outstanding) wait_for_change(c);
    --c->waiters;
    c->worker = NULL;
    c->detaching = false;
    leave(c);
    restore_cancellation(saved);
}

uint8_t hue_std_thread_stop(uint64_t key) {
    registry_lock();
    struct channel_u64 **link = &named;
    while (*link && (*link)->key != key) link = &(*link)->next;
    struct channel_u64 *c = *link;
    bool removed = false;
    if (c && c->managed) {
        enter(c);
        if (!c->worker && !c->outstanding) {
            *link = c->next;
            c->key = 0;
            removed = true;
        }
        leave(c);
    }
    registry_unlock();
    if (removed) hue_std_channel_close(c);
    return removed;
}

/* Pin both fences under the registry lock. Drop that lock before waiting
   so unrelated lookups, publishers and submitters can continue. */
struct fence { struct channel_u64 *channel; uint64_t target; };
static struct fence pin(struct channel_u64 *c) {
    enter(c);
    ++c->waiters;
    struct fence f = {c, c->submitted};
    leave(c);
    return f;
}
static bool finish_fence(struct fence f) {
    struct channel_u64 *c = f.channel;
    enter(c);
    while (!c->closing && c->completed < f.target) wait_for_change(c);
    bool complete = c->completed >= f.target;
    if (!--c->waiters && c->closing) publish_change(c);
    leave(c);
    return complete;
}

uint8_t hue_std_thread_sync(uint64_t first, uint64_t second) {
    int saved = disable_cancellation();
    registry_lock();
    struct channel_u64 *a = by_key(first), *b = by_key(second);
    bool ok = (first == 1 || a) && (second == 1 || b);
    struct fence left = {0}, right = {0};
    if (ok && a) left = pin(a);
    if (ok && b && b != a) right = pin(b);
    registry_unlock();
    if (left.channel && !finish_fence(left)) ok = false;
    if (right.channel && !finish_fence(right)) ok = false;
    restore_cancellation(saved);
    return ok;
}

uint8_t hue_std_thread_busy(uint64_t key) {
    if (!registry_try()) return 1;
    struct channel_u64 *c = by_key(key);
    bool busy = c != NULL;
    if (c && try_enter(c)) {
        busy = c->outstanding != 0;
        leave(c);
    }
    registry_unlock();
    return busy;
}

uint8_t hue_std_thread_publish(uint64_t key, uint64_t value) {
    if (!registry_try()) return 0;
    struct channel_u64 *c = by_key(key);
    bool ok = key == 1;
    if (ok) {
        main_latest = value;
        main_published = true;
    } else if (c && try_enter(c)) {
        c->latest = value;
        c->published = ok = true;
        leave(c);
    }
    registry_unlock();
    return ok;
}

static struct mailbox *inbox(uint64_t key) {
    if (key == 1) return &main_inbox;
    struct channel_u64 *c = by_key(key);
    return c ? &c->inbox : NULL;
}

uint8_t hue_std_thread_push(uint64_t key, uint64_t value) {
    if (!registry_try()) return 0;
    struct mailbox *box = inbox(key);
    bool ok = box && box->count + box->reserved < 32;
    if (ok) {
        box->data[(box->head + box->count) % 32] = value;
        ++box->count;
    }
    registry_unlock();
    return ok;
}

uint8_t hue_std_thread_pull(uint64_t key, uint64_t *out) {
    if (!registry_try()) return 0;
    struct mailbox *box = inbox(key);
    bool ok = box && box->count;
    if (ok) {
        *out = box->data[box->head];
        box->head = (box->head + 1) % 32;
        --box->count;
    }
    registry_unlock();
    return ok;
}

/* Reserve an inbox entry before accepting work. A replacement thread
   never inherits messages for a closed registration. */
uint8_t hue_std_thread_run_to(uint64_t key, uint64_t destination, uint64_t input) {
    if (!registry_try()) return 0;
    struct channel_u64 *c = by_key(key);
    struct mailbox *box = inbox(destination);
    bool sent = c && c->managed && box && box->count + box->reserved < 32 &&
                try_enter(c) && send_locked(c, input, destination, NULL);
    if (sent) ++box->reserved;
    registry_unlock();
    return sent;
}

static void deliver(uint64_t key, uint64_t result) {
    registry_lock();
    struct mailbox *box = inbox(key);
    if (box) {
        --box->reserved;
        box->data[(box->head + box->count) % 32] = result;
        ++box->count;
    }
    registry_unlock();
}

/* Main-thread blocks use a separate bounded FIFO. Only the application's
   main loop pumps it. Never hold the registry while running user code. */
static struct {
    struct queued_block job[32];
    unsigned head, count;
} main_jobs;

uint8_t hue_std_thread_dispatch(uint64_t key, block_fn block, uint64_t input) {
    if (!block || !registry_try()) return 0;
    bool sent = false;
    if (key == 1) {
        if (main_jobs.count < 32) {
            unsigned slot = (main_jobs.head + main_jobs.count) % 32;
            main_jobs.job[slot] = (struct queued_block){.run = block, .input = input};
            ++main_jobs.count;
            sent = true;
        }
    } else {
        struct channel_u64 *c = by_key(key);
        sent = c && c->blocks && try_enter(c) && send_locked(c, input, 0, block);
    }
    registry_unlock();
    return sent;
}

uint8_t hue_std_thread_dispatch_copy(uint64_t key, block_copy_fn block,
                                     const void *input, uint64_t size) {
    if (!block || !input || !size) return 0;
    if (key == 1) {
        if (!registry_try()) return 0;
        if (main_jobs.count >= 32) {
            registry_unlock();
            return 0;
        }
        unsigned slot = (main_jobs.head + main_jobs.count) % 32;
        struct queued_block *job = &main_jobs.job[slot];
        void *payload = NULL;
        if (size > INLINE_BLOCK_BYTES) {
            payload = malloc((size_t)size);
            if (!payload) {
                registry_unlock();
                return 0;
            }
            memcpy(payload, input, (size_t)size);
        }
        *job = (struct queued_block){.copy = block, .size = (size_t)size, .payload = payload};
        if (size <= INLINE_BLOCK_BYTES)
            memcpy(job->inline_payload, input, (size_t)size);
        ++main_jobs.count;
        registry_unlock();
        return 1;
    }
    if (!registry_try()) return 0;
    struct channel_u64 *c = by_key(key);
    if (!c || !c->blocks || !try_enter(c)) {
        registry_unlock();
        return 0;
    }
    uint8_t sent = send_copy_locked(c, block, input, size);
    registry_unlock();
    return sent;
}

uint64_t hue_std_thread_pump(uint64_t limit) {
    uint64_t done = 0;
    while (done < limit) {
        registry_lock();
        if (!main_jobs.count) {
            registry_unlock();
            break;
        }
        unsigned slot = main_jobs.head;
        struct queued_block job = main_jobs.job[slot];
        main_jobs.job[slot] = (struct queued_block){0};
        main_jobs.head = (slot + 1) % 32;
        --main_jobs.count;
        registry_unlock();
        const void *payload = job.payload ? job.payload : job.inline_payload;
        uint64_t result = job.copy ? job.copy(payload) : job.run(job.input);
        free(job.payload);
        registry_lock();
        main_latest = result;
        main_published = true;
        registry_unlock();
        ++done;
    }
    return done;
}

/* A service is a registered host. Engine commands require its private
   handle. An ordinary named Hue block can never invoke the native consumer. */
void *hue_std_thread_service(const uint8_t *name, uint64_t len, hue_context_job consume,
                             void *context, uint64_t capacity) {
    if (!capacity) return NULL;
    struct channel_u64 *c = hue_std_thread_host(consume, context, capacity - 1);
    if (c && !hue_std_thread_bind(c, name, len)) {
        hue_std_channel_close(c);
        return NULL;
    }
    return c;
}
