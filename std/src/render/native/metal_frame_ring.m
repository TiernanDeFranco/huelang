#import "metal_frame_ring.h"
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <math.h>

#define HUE_METAL_MAX_FRAMES 8u
struct HueMetalFrameSlot {
    id<MTLBuffer> buffer;
    id<MTLCommandBuffer> pending;
    uint64_t serial;
};
struct HueMetalFrameRing {
    id<MTLCommandQueue> queue;
    struct HueMetalFrameSlot slots[HUE_METAL_MAX_FRAMES];
    size_t capacity, used;
    uint32_t count, next, active;
    uint64_t serial, timing_serial, timing_ns;
};

/* Metal reports GPU start/end after completion, in seconds. Keep the last
 * successfully measured submission rather than waiting for an in-flight one. */
static void timing_sample(const struct HueMetalFrameSlot *slot,uint64_t *serial,uint64_t *ns){
    if(!slot->pending||slot->serial<=*serial||slot->pending.status!=MTLCommandBufferStatusCompleted)return;
    double start=slot->pending.GPUStartTime,end=slot->pending.GPUEndTime,duration=(end-start)*1e9;
    if(start>0.0&&isfinite(duration)&&duration>=1.0&&duration<(double)UINT64_MAX){
        *serial=slot->serial;*ns=(uint64_t)duration;
    }
}
HueMetalFrameRing *hue_metal_frame_ring_create(id<MTLDevice> device,id<MTLCommandQueue> queue,size_t capacity,uint32_t slots) {
    if (!device || !queue || queue.device != device || !device.hasUnifiedMemory || !capacity ||
        capacity > device.maxBufferLength || slots < 2 || slots > HUE_METAL_MAX_FRAMES) return NULL;
    HueMetalFrameRing *ring=calloc(1,sizeof(*ring));
    if (!ring) return NULL;
    ring->queue=[queue retain]; ring->capacity=capacity; ring->count=slots; ring->active=UINT32_MAX;
    for (uint32_t i=0;i<slots;++i) {
        ring->slots[i].buffer=[device newBufferWithLength:capacity options:MTLResourceStorageModeShared | MTLResourceCPUCacheModeWriteCombined];
        if (!ring->slots[i].buffer || !ring->slots[i].buffer.contents) { hue_metal_frame_ring_destroy(ring); return NULL; }
    }
    return ring;
}
void hue_metal_frame_ring_destroy(HueMetalFrameRing *ring) {
    if (!ring) return;
    for(uint32_t i=0;i<ring->count;++i) {
        struct HueMetalFrameSlot *slot=&ring->slots[i];
        // A recording buffer was never committed. All other buffers were.
        if (slot->pending && i!=ring->active) [slot->pending waitUntilCompleted];
        [slot->pending release]; [slot->buffer release];
    }
    [ring->queue release]; free(ring);
}
rhi_result_t hue_metal_frame_begin(HueMetalFrameRing *ring,id<MTLCommandBuffer> *out) {
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out=nil;
    if (!ring) return RHI_ERROR_INVALID_ARGUMENT;
    if (ring->active!=UINT32_MAX) return RHI_ERROR_INVALID_STATE;
    for(uint32_t n=0;n<ring->count;++n) {
        uint32_t i=(ring->next+n)%ring->count;
        struct HueMetalFrameSlot *slot=&ring->slots[i];
        if(slot->pending) {
            MTLCommandBufferStatus status=slot->pending.status;
            if(status!=MTLCommandBufferStatusCompleted && status!=MTLCommandBufferStatusError) continue;
            timing_sample(slot,&ring->timing_serial,&ring->timing_ns);
            [slot->pending release];slot->pending=nil;slot->serial=0;
            if(status==MTLCommandBufferStatusError) return RHI_ERROR_BACKEND;
        }
        slot->pending=[[ring->queue commandBuffer] retain];
        if(!slot->pending)return RHI_ERROR_BACKEND;
        ring->active=i;ring->used=0;ring->next=(i+1)%ring->count;*out=slot->pending;
        return RHI_OK;
    }
    return RHI_SKIP;
}
rhi_result_t hue_metal_frame_alloc(HueMetalFrameRing *ring,size_t size,size_t alignment,HueMetalFrameSpan *out) {
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    memset(out,0,sizeof(*out));
    if(!ring || !size || !alignment || (alignment&(alignment-1)) || alignment>4096)return RHI_ERROR_INVALID_ARGUMENT;
    if(ring->active==UINT32_MAX)return RHI_ERROR_INVALID_STATE;
    if(ring->used>SIZE_MAX-(alignment-1))return RHI_ERROR_LIMIT;
    size_t start=(ring->used+alignment-1)&~(alignment-1);
    if(start>ring->capacity || size>ring->capacity-start)return RHI_ERROR_LIMIT;
    id<MTLBuffer> buffer=ring->slots[ring->active].buffer;
    void *cpu=(unsigned char *)buffer.contents+start;
    if((uintptr_t)cpu&(alignment-1))return RHI_ERROR_UNSUPPORTED;
    out->cpu=cpu;out->buffer=buffer;out->offset=start;out->size=size;
    ring->used=start+size;return RHI_OK;
}
rhi_result_t hue_metal_frame_submit(HueMetalFrameRing *ring) {
    if(!ring || ring->active==UINT32_MAX)return RHI_ERROR_INVALID_STATE;
    id<MTLCommandBuffer> pending=ring->slots[ring->active].pending;
    if(pending.status!=MTLCommandBufferStatusNotEnqueued)return RHI_ERROR_INVALID_STATE;
    if(ring->serial==UINT64_MAX)return RHI_ERROR_LIMIT;
    ring->slots[ring->active].serial=++ring->serial;
    [pending commit];ring->active=UINT32_MAX;ring->used=0;return RHI_OK;
}
rhi_result_t hue_metal_frame_cancel(HueMetalFrameRing *ring) {
    if(!ring || ring->active==UINT32_MAX)return RHI_ERROR_INVALID_STATE;
    struct HueMetalFrameSlot *slot=&ring->slots[ring->active];
    if(slot->pending.status!=MTLCommandBufferStatusNotEnqueued)return RHI_ERROR_INVALID_STATE;
    [slot->pending release];slot->pending=nil;ring->active=UINT32_MAX;ring->used=0;return RHI_OK;
}
size_t hue_metal_frame_available(const HueMetalFrameRing *ring) {
    return ring && ring->active!=UINT32_MAX?ring->capacity-ring->used:0;
}

uint64_t hue_metal_frame_gpu_ns(const HueMetalFrameRing *ring){
    if(!ring)return 0;
    uint64_t serial=ring->timing_serial,ns=ring->timing_ns;
    for(uint32_t i=0;i<ring->count;++i)timing_sample(&ring->slots[i],&serial,&ns);
    return ns;
}
