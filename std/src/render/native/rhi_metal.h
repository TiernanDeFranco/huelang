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
    /* Optional native Tier 2 variant with the canonical heap ABI: buffer(0)
     * 512 GPU addresses, buffer(1) 256 texture IDs, buffer(2) 128 sampler
     * IDs, buffer(29) same Draw payload, buffer(30) 512 byte lengths.
     * Same reflection as the direct artifact; these bytes must have been
     * built for this ABI. Always supply the direct artifact as fallback. */
    const void *bindless_library;
    size_t bindless_library_size;
    const char *bindless_entry;
} rhi_metal_shader_t;
/* Optional backend_user adapter for Cocoa presentation. window is the NSWindow
 * pointer returned by hue_window_native_window, on its owning main thread.
 * The backend retains the window/view and installs its own CAMetalLayer as a
 * sublayer. Shutdown before closing the window is recommended. The optional
 * native hook is code trusted by the caller: it may encode a final blit and
 * attach a presentation observer but may not commit/retain the command as
 * mutable, reenter the RHI, or encode another render pass. Objects are borrowed for the call.
 * readable_drawables enables blit source use for diagnostics/capture only.
 * The default framebuffer-only path omits capture bandwidth. */
#define RHI_METAL_SURFACE_ABI_VERSION 2u
typedef struct rhi_metal_surface {
    uint32_t abi_version;
    void *window;
    uint32_t readable_drawables;
    void (*will_present)(void *user, void *drawable, void *command_buffer);
    void *user;
    uint32_t track_presentations; /* opt-in diagnostic counter */
} rhi_metal_surface_t;
const rhi_backend_t *rhi_metal_backend(void);
uint64_t rhi_metal_presented_frames(const rhi_t *device);
/* Diagnostic counters for unified-memory direct vs ordered GPU-copy writes. */
void rhi_metal_update_bytes(const rhi_t *,uint64_t *direct,uint64_t *ordered);
/* Native diagnostics: -1 for invalid handle, 0 direct, 1 native argument tables.
 * Exact last submission GPU interval, or zero if no valid completed sample. */
int32_t rhi_metal_pipeline_binding_mode(const rhi_t *,rhi_pipeline_t);
uint64_t rhi_metal_last_gpu_ns(const rhi_t *);
#endif
