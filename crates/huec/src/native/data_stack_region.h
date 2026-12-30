#ifndef HUE_DATA_STACK_REGION_H
#define HUE_DATA_STACK_REGION_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* Compiler-private storage provider, not a public Hue allocation API.
   Each live descriptor is a single, noncopyable logical region. The
   compiler must prove that append/rewind/close are used with the correct
   owner, element layout and lifetime. A returned pointer denotes raw space,
   not initialized values. */
typedef struct hue_data_stack_region {
    uint8_t *base;
    size_t capacity;
    size_t committed;
    size_t used;
    size_t reserved;
    size_t page_size;
    unsigned mode;
} hue_data_stack_region;

#define HUE_DATA_STACK_FIXED 1u
#define HUE_DATA_STACK_VIRTUAL 2u
#define HUE_DATA_STACK_DEFAULT_BYTES UINT64_C(2147483648)

/* region must be zero-initialized and not live. On failure it is unchanged. */
bool hue_ds_open_fixed(hue_data_stack_region *region, void *backing, size_t bytes);
bool hue_ds_open_virtual(hue_data_stack_region *region, uint64_t bytes);
/* Zero-sized appends are not admitted. A failed append preserves used,
   committed, and all prior bytes; *out becomes NULL. */
bool hue_ds_append(hue_data_stack_region *region, size_t bytes, size_t alignment, void **out);
/* Marks are offsets. Rewind changes logical lifetime, not the base or the
   committed high-water mark. The verifier must retire references to popped
   storage before it is reused. */
bool hue_ds_rewind(hue_data_stack_region *region, size_t mark);
bool hue_ds_close(hue_data_stack_region *region);

/* Lowered bounded arrays retain their logical len separately. Reserve once,
   commit a prefix before writes, and close at the verified lexical end.
   The prefix protocol does not modify used; do not mix it with append/rewind.
   Lowering may skip prefix calls when committed already covers the write. */
void *hue_ds_begin(hue_data_stack_region *region);
uint64_t hue_ds_prefix(hue_data_stack_region *region, uint64_t bytes);
void hue_ds_fill_u8(hue_data_stack_region *region,uint64_t offset,uint64_t count,uint64_t value);
void hue_ds_end(hue_data_stack_region *region);
#if defined(HUE_DATA_STACK_TESTING)
void hue_ds_trim_test_cache(void);
#endif
#endif
