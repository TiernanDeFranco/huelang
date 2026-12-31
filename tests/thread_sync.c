/* Native regression for the private scheduler. Compile as a single C17 unit. */
#include "../std/src/thread/channel.c"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>

static atomic_bool started, release;
static uint64_t hold(uint64_t input) {
    atomic_store(&started, true);
    while (!atomic_load(&release)) {}
    return input + 1;
}
static uint64_t identity(uint64_t input) {
    (void)input;
#ifdef _WIN32
    return GetCurrentThreadId();
#else
    return worker_identity(pthread_self());
#endif
}
static uint64_t twice(uint64_t input) { return input * 2; }
struct Pair { uint64_t left, right; };
static uint64_t pair_sum(const void *opaque) {
    const struct Pair *pair = opaque;
    return pair->left + pair->right;
}
struct Big { unsigned char bytes[192]; };
static uint64_t big_check(const void *opaque) {
    const struct Big *big = opaque;
    return big->bytes[0] == 7 && big->bytes[191] == 9 ? 1 : 0;
}

static uint64_t command(void *ctx, uint64_t value) {
    uint64_t *sum = ctx;
    *sum += value;
    return 999;
}

static void host_test(void) {
    const uint8_t *name = (const uint8_t *)"Host";
    uint64_t sum = 0, result = 0;
    void *host = hue_std_thread_service(name, 4, command, &sum, 2);
    assert(host);
    uint64_t key = hue_std_thread_find(name, 4);
    assert(key && !hue_std_thread_stop(key) && !hue_std_thread_submit(key, 1));
    while (!hue_std_thread_dispatch(key, hold, 6)) {}
    while (!atomic_load(&started)) {}
    assert(!hue_std_thread_dispatch(key, twice, 1));
    struct Pair pair = { 1, 2 };
    assert(!hue_std_thread_dispatch_copy(key, pair_sum, &pair, sizeof pair));
    uint64_t ticket = hue_std_thread_host_post(host, 3);
    assert(ticket && !hue_std_thread_host_try_post(host, 4));
    atomic_store(&release, true);
    assert(hue_std_thread_host_wait(host, ticket));
    assert(sum == 3);
    assert(hue_std_thread_peek(key, &result) && result == 7);
    assert(!hue_std_thread_host_wait(host, ticket + 1));
    while (!hue_std_thread_dispatch_copy(key, pair_sum, &pair, sizeof pair)) {}
    assert(hue_std_thread_sync(key, key));
    assert(hue_std_thread_peek(key, &result) && result == 3 && sum == 3);
    assert(hue_std_thread_host_post(host, 8));
    hue_std_channel_close(host);
    assert(sum == 11 && !hue_std_thread_find(name, 4));
    atomic_store(&release, false);
    atomic_store(&started, false);
}

int main(void) {
    host_test();
    const uint8_t *name = (const uint8_t *)"Physics";
    uint64_t first = hue_std_thread_create(name, 7, 2);
    uint64_t second = hue_std_thread_create((const uint8_t *)"Audio", 5, 3);
    assert(first && second && first != second);
    assert(!hue_std_thread_create(name, 7, 1));
    assert(!hue_std_thread_create((const uint8_t *)"Main", 4, 1));
    uint64_t observed = 0;
    assert(!hue_std_thread_submit(first, 1));
    struct Pair pair = { 19, 23 };
    while (!hue_std_thread_dispatch_copy(first, pair_sum, &pair, sizeof pair)) {}
    assert(hue_std_thread_sync(first, first));
    assert(hue_std_thread_peek(first, &observed) && observed == 42);
    while (!hue_std_thread_dispatch_copy(1, pair_sum, &pair, sizeof pair)) {}
    assert(hue_std_thread_pump(1) == 1);
    assert(hue_std_thread_peek(1, &observed) && observed == 42);
    struct Big big = {0};
    big.bytes[0] = 7;
    big.bytes[191] = 9;
    while (!hue_std_thread_dispatch_copy(first, big_check, &big, sizeof big)) {}
    assert(hue_std_thread_sync(first, first));
    assert(hue_std_thread_peek(first, &observed) && observed == 1);
    while (!hue_std_thread_dispatch_copy(1, big_check, &big, sizeof big)) {}
    big.bytes[0] = 0;
    big.bytes[191] = 0;
    assert(hue_std_thread_pump(0) == 0);
    assert(hue_std_thread_pump(1) == 1);
    assert(hue_std_thread_peek(1, &observed) && observed == 1);
    assert(hue_std_thread_pump(1) == 0);
    while (!hue_std_thread_dispatch(first, identity, 0)) {}
    assert(hue_std_thread_sync(first, first));
    assert(hue_std_thread_peek(first, &observed) && observed != identity(0));
    for (int i = 0; i < 32; ++i) assert(hue_std_thread_dispatch(1, identity, 0));
    assert(!hue_std_thread_dispatch(1, identity, 0));
    assert(hue_std_thread_pump(1) == 1);
    assert(hue_std_thread_peek(1, &observed) && observed == identity(0));
    assert(hue_std_thread_pump(40) == 31);
    void *a = hue_std_thread_attach(first, hold);
    void *b = hue_std_thread_attach(second, twice);
    assert(a && b && !hue_std_thread_attach(first, twice));
    assert(!hue_std_thread_stop(first));
    while (!hue_std_thread_run_to(first, 1, 10)) {}
    while (!atomic_load(&started)) {}
    assert(hue_std_thread_busy(first));
    assert(!hue_std_thread_stop(first)); /* live lease with actual in-flight callback */
    assert(hue_std_thread_run_to(first, 1, 20));
    assert(!hue_std_thread_run_to(first, 1, 30));
    for (unsigned i = 0; i < 30; ++i) assert(hue_std_thread_push(1, i));
    assert(!hue_std_thread_push(1, 999));
    uint64_t out = 0;
    while (!hue_std_thread_submit(second, 17)) {}
    assert(hue_std_thread_sync(second, second));
    assert(hue_std_thread_peek(second, &out) && out == 34);
    assert(!hue_std_thread_peek(first, &out) && out == 34);
    atomic_store(&release, true);
    assert(hue_std_thread_sync(first, second));
    for (unsigned i = 0; i < 30; ++i)
        assert(hue_std_thread_pull(1, &out) && out == i);
    assert(hue_std_thread_pull(1, &out) && out == 11);
    assert(hue_std_thread_pull(1, &out) && out == 21);
    assert(!hue_std_thread_pull(1, &out) && out == 21);
    hue_std_thread_detach(a);
    a = hue_std_thread_attach(first, twice);
    assert(a && !hue_std_thread_peek(first, &out));
    for (unsigned i = 0; i < 10000; ++i) {
        while (!hue_std_thread_run_to(first, second, i)) {}
        assert(hue_std_thread_sync(first, second));
        assert(hue_std_thread_pull(second, &out) && out == 2 * i);
    }
    hue_std_thread_detach(a);
    hue_std_thread_detach(b);
    assert(hue_std_thread_stop(first) && hue_std_thread_stop(second));
    assert(!hue_std_thread_sync(first, second));
    assert(!hue_std_thread_submit(first, 12));
    puts("scheduler: two independent workers, reservations, FIFO, rebind and 10000 fences passed");
}

