#ifndef HUE_STD_PARALLEL_POOL_H
#define HUE_STD_PARALLEL_POOL_H

#include <stddef.h>
#include <stdint.h>

void *hue_std_parallel_pool_open(uint32_t workers, size_t min_items);
void hue_std_parallel_pool_close(void *pool);

// Each index in [0, len) belongs to one callback range. The callback and its
// context are released before return, including on the serial path.
typedef void (*hue_parallel_visit)(void *context, size_t begin, size_t end);
void hue_std_parallel_run(void *pool, size_t len, hue_parallel_visit visit, void *context);
void hue_std_parallel_run_weighted(void *pool, size_t len, size_t work_items,
                                   hue_parallel_visit visit, void *context);

#endif
