#ifndef HUE_RHI_METAL_H
#define HUE_RHI_METAL_H
#include "rhi.h"
/* Explicit native artifact adapter. Both stages carry the complete identical
 * reflected binding table from hue shader --backend metal, with their own
 * entry names. Borrowed only during create_pipeline. A minimum is required for
 * each storage buffer; sizes_slots lists runtime-sized buffers in MSL order.
 * This is a trusted host boundary, not reflection of arbitrary metallib bytes. */
typedef struct rhi_metal_shader {
    const void *library;
    size_t library_size;
    const char *entry;
    uint32_t draw_size;
    uint32_t min_bytes[RHI_MAX_AUTO_BIND]; /* indexed by binding slot */
    uint32_t sizes_count;
    uint8_t sizes_slots[RHI_MAX_AUTO_BIND];
} rhi_metal_shader_t;
const rhi_backend_t *rhi_metal_backend(void);
#endif
