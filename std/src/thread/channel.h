#ifndef HUE_STD_THREAD_CHANNEL_H
#define HUE_STD_THREAD_CHANNEL_H
#include <stdint.h>

/* Native adapter for a persistent stateful worker. The caller keeps context
   alive until close returns and gives the worker exclusive access to mutable
   state. Never pass an unverified pointer through a Hue scalar callback. */
typedef uint64_t (*hue_context_job)(void *context, uint64_t input);
typedef uint64_t (*hue_thread_block_copy)(const void *input);
/* Register a host with total capacity including one reserved command
   slot. A duplicate name fails. Close after all producers have stopped. */
void *hue_std_thread_service(const uint8_t *name, uint64_t len, hue_context_job consume,
                             void *context, uint64_t capacity);
/* Host-owned named worker. Only private submissions invoke the stateful
   callback. Public #threaded blocks share the FIFO but cannot step the host.
   Bind separately for a public name. A failed bind leaves a usable private
   worker. Post returns a ticket or zero if full. Try-post also rejects lock
   contention. Wait on a ticket before reading the corresponding state. */
void *hue_std_thread_host(hue_context_job worker, void *context, uint64_t public_capacity);
uint64_t hue_std_thread_bind(void *channel, const uint8_t *name, uint64_t len);
uint64_t hue_std_thread_host_post(void *channel, uint64_t input);
uint64_t hue_std_thread_host_try_post(void *channel, uint64_t input);
uint8_t hue_std_thread_host_wait(void *channel, uint64_t ticket);
void *hue_std_channel_open_context(hue_context_job worker, void *context, uint64_t capacity);
void *hue_std_channel_open_u64(uint64_t (*worker)(uint64_t), uint64_t capacity);
uint64_t hue_std_channel_worker_id(void *channel);
uint8_t hue_std_channel_set_name(void *channel, const uint8_t *name, uint64_t len);
uint8_t hue_std_channel_try_submit_u64(void *channel, uint64_t input);
uint8_t hue_std_channel_try_latest_u64(void *channel, uint64_t *output);
uint8_t hue_std_channel_try_send_u64(void *channel, uint64_t input);
uint8_t hue_std_channel_try_receive_u64(void *channel, uint64_t *output);
uint8_t hue_std_channel_receive_u64(void *channel, uint64_t *output);
/* Copy one verified C-layout value into a worker or Main mailbox. Values up
   to 128 bytes avoid a per-job allocation. The callback must not retain the
   pointer. Returns zero on contention, missing worker, full queue or OOM. */
uint8_t hue_std_thread_dispatch_copy(uint64_t key, hue_thread_block_copy block,
                                     const void *input, uint64_t size);
void hue_std_channel_close(void *channel);
#endif
