#ifndef HUE_METAL_FRAME_RING_H
#define HUE_METAL_FRAME_RING_H
/* Internal Metal frame allocator. Single render-thread ownership. CPU spans
 * are writable only during the current frame, before submission; they are
 * already part of the GPU buffer (no source or staging copy). */
#import <Metal/Metal.h>
#include <stddef.h>
#include <stdint.h>
#include "rhi.h"

typedef struct HueMetalFrameRing HueMetalFrameRing;
typedef struct HueMetalFrameSpan {
    void *cpu;
    id<MTLBuffer> buffer; /* borrowed; valid until the slot is recycled */
    size_t offset, size;
} HueMetalFrameSpan;
HueMetalFrameRing *hue_metal_frame_ring_create(id<MTLDevice>, id<MTLCommandQueue>, size_t capacity, uint32_t slots);
void hue_metal_frame_ring_destroy(HueMetalFrameRing *);
/* RHI_SKIP means all slots still occupied by GPU work; never overwrites one. */
rhi_result_t hue_metal_frame_begin(HueMetalFrameRing *, id<MTLCommandBuffer> *);
rhi_result_t hue_metal_frame_alloc(HueMetalFrameRing *, size_t size, size_t alignment, HueMetalFrameSpan *);
/* Optional retained spill pages, in this same GPU-retired slot. total_capacity
 * includes the primary allocation and all retained pages. Fixed allocation
 * above remains strict. No page referenced in this recording can be replaced. */
rhi_result_t hue_metal_frame_alloc_growing(HueMetalFrameRing *, size_t size, size_t alignment,
    size_t total_capacity, HueMetalFrameSpan *);
/* Caller must finish encoding and end all encoders before submitting. */
rhi_result_t hue_metal_frame_submit(HueMetalFrameRing *);
rhi_result_t hue_metal_frame_cancel(HueMetalFrameRing *);
size_t hue_metal_frame_available(const HueMetalFrameRing *);
/* Most recent completed GPU command-buffer interval; never waits. */
uint64_t hue_metal_frame_gpu_ns(const HueMetalFrameRing *);
#endif
