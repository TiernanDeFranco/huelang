#import "metal_frame_ring.h"
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <math.h>

#define HUE_METAL_MAX_FRAMES 8u
#define HUE_METAL_MAX_SPILL_PAGES 16u
struct HueMetalSpillPage {
    id<MTLBuffer> buffer;
    size_t capacity,used;
};
struct HueMetalFrameSlot {
    id<MTLBuffer> buffer;
    id<MTLCommandBuffer> pending;
    uint64_t serial;
    struct HueMetalSpillPage spill[HUE_METAL_MAX_SPILL_PAGES];
    uint32_t spill_count;
    size_t spill_bytes;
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
        for(uint32_t j=0;j<slot->spill_count;++j)[slot->spill[j].buffer release];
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
        for(uint32_t j=0;j<slot->spill_count;++j)slot->spill[j].used=0;
        ring->active=i;ring->used=0;ring->next=(i+1)%ring->count;*out=slot->pending;
        return RHI_OK;
    }
    return RHI_SKIP;
}
static rhi_result_t alloc_span(id<MTLBuffer> buffer,size_t capacity,size_t*used,size_t size,size_t alignment,HueMetalFrameSpan*out){
    if(*used>SIZE_MAX-(alignment-1))return RHI_ERROR_LIMIT;
    size_t start=(*used+alignment-1)&~(alignment-1);
    if(start>capacity||size>capacity-start)return RHI_ERROR_LIMIT;
    void *cpu=(unsigned char*)buffer.contents+start;
    if((uintptr_t)cpu&(alignment-1))return RHI_ERROR_UNSUPPORTED;
    out->cpu=cpu;out->buffer=buffer;out->offset=start;out->size=size;
    *used=start+size;return RHI_OK;
}
rhi_result_t hue_metal_frame_alloc(HueMetalFrameRing *ring,size_t size,size_t alignment,HueMetalFrameSpan *out) {
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    memset(out,0,sizeof(*out));
    if(!ring || !size || !alignment || (alignment&(alignment-1)) || alignment>4096)return RHI_ERROR_INVALID_ARGUMENT;
    if(ring->active==UINT32_MAX)return RHI_ERROR_INVALID_STATE;
    return alloc_span(ring->slots[ring->active].buffer,ring->capacity,&ring->used,size,alignment,out);
}
rhi_result_t hue_metal_frame_alloc_growing(HueMetalFrameRing*ring,size_t size,size_t alignment,size_t total_capacity,HueMetalFrameSpan*out){
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    memset(out,0,sizeof(*out));
    if(!ring||!size||!alignment||(alignment&(alignment-1))||alignment>4096)return RHI_ERROR_INVALID_ARGUMENT;
    if(ring->active==UINT32_MAX)return RHI_ERROR_INVALID_STATE;
    struct HueMetalFrameSlot*slot=&ring->slots[ring->active];
    if(total_capacity<ring->capacity||slot->spill_bytes>total_capacity-ring->capacity)return RHI_ERROR_LIMIT;
    // Normal frames use exactly the old fast path; no extra allocation.
    rhi_result_t result=hue_metal_frame_alloc(ring,size,alignment,out);
    if(result!=RHI_ERROR_LIMIT)return result;
    const size_t budget=total_capacity-ring->capacity;
    if(size>budget||size>ring->queue.device.maxBufferLength)return RHI_ERROR_LIMIT;
    for(uint32_t i=0;i<slot->spill_count;++i){
        struct HueMetalSpillPage*p=&slot->spill[i];
        result=alloc_span(p->buffer,p->capacity,&p->used,size,alignment,out);
        if(result!=RHI_ERROR_LIMIT)return result;
    }
    // A completed frame can retain pages smaller than tomorrow's uploads.
    // Plan reclamation of unused pages only. Do not modify any slot until
    // the replacement allocation and requested span are known to succeed.
    uint8_t discard[HUE_METAL_MAX_SPILL_PAGES]={0};
    size_t available=budget-slot->spill_bytes;
    uint32_t count=slot->spill_count;
    while(available<size||count==HUE_METAL_MAX_SPILL_PAGES){
        uint32_t best=UINT32_MAX;
        for(uint32_t i=0;i<slot->spill_count;++i)
            if(!discard[i]&&!slot->spill[i].used&&(best==UINT32_MAX||slot->spill[i].capacity>slot->spill[best].capacity))best=i;
        if(best==UINT32_MAX)return RHI_ERROR_LIMIT;
        discard[best]=1;available+=slot->spill[best].capacity;--count;
    }
    size_t capacity=size>ring->capacity?size:ring->capacity;
    if(capacity>available)capacity=available;
    if(capacity>ring->queue.device.maxBufferLength)capacity=ring->queue.device.maxBufferLength;
    id<MTLBuffer> buffer=[ring->queue.device newBufferWithLength:capacity options:MTLResourceStorageModeShared|MTLResourceCPUCacheModeWriteCombined];
    if(!buffer||!buffer.contents){[buffer release];return RHI_ERROR_OUT_OF_MEMORY;}
    size_t used=0;
    result=alloc_span(buffer,capacity,&used,size,alignment,out);
    if(result){[buffer release];return result;}
    // At most one replacement buffer exists temporarily beyond the retained
    // budget; allocation failure cannot discard the old reusable pages.
    uint32_t keep=0;
    for(uint32_t i=0;i<slot->spill_count;++i){
        if(discard[i]){
            slot->spill_bytes-=slot->spill[i].capacity;
            [slot->spill[i].buffer release];
        }else slot->spill[keep++]=slot->spill[i];
    }
    slot->spill[keep++]=(struct HueMetalSpillPage){buffer,capacity,used};
    slot->spill_count=keep;slot->spill_bytes+=capacity;
    return RHI_OK;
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
