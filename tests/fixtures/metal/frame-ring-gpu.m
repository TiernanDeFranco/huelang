#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "metal_frame_ring.h"
#import <objc/runtime.h>
#include <stdio.h>
#include <stdint.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"frame ring line %d failed: %s\n",__LINE__,#x); return __LINE__;} } while(0)
// Fault injection in this test process only. The real Metal device remains
// responsible for all other allocations and actual rendered pixels.
static IMP real_new_buffer;
static unsigned refused_allocations;
static id<MTLBuffer> refuse_one_size(id self,SEL cmd,NSUInteger length,MTLResourceOptions options){
    if(length==10240){++refused_allocations;return nil;}
    return ((id<MTLBuffer>(*)(id,SEL,NSUInteger,MTLResourceOptions))real_new_buffer)(self,cmd,length,options);
}
int main(int argc,const char **argv){ @autoreleasepool {
    CHECK(argc==4);
    id<MTLDevice>d=MTLCreateSystemDefaultDevice(); CHECK(d && d.hasUnifiedMemory);
    id<MTLCommandQueue>q=[d newCommandQueue]; CHECK(q);
    NSError*e=nil;
    id<MTLLibrary>l=[d newLibraryWithURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]] error:&e]; CHECK(l);
    MTLRenderPipelineDescriptor*p=[MTLRenderPipelineDescriptor new];
    p.vertexFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[2]]];
    p.fragmentFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];
    p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState>state=[d newRenderPipelineStateWithDescriptor:p error:&e]; CHECK(state);
    MTLTextureDescriptor*t=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:64 height:64 mipmapped:NO];
    t.storageMode=MTLStorageModeShared;t.usage=MTLTextureUsageRenderTarget;
    id<MTLTexture>targets[4],spill_targets[4];id<MTLCommandBuffer>commands[4];id<MTLBuffer>buffers[4],spill_buffers[4],small_buffers[4];void*addresses[4],*spill_addresses[4];
    HueMetalFrameRing*ring=hue_metal_frame_ring_create(d,q,4096,3);CHECK(ring);
    id<MTLSharedEvent>gate=[d newSharedEvent]; CHECK(gate);
    for(int i=0;i<4;i++) {
        if(i==3){
            // Deterministically hold three submissions in flight. A fourth
            // frame must not recycle any CPU/GPU memory before completion.
            id<MTLCommandBuffer>blocked=nil; rhi_result_t result=hue_metal_frame_begin(ring,&blocked);
            // All three GPU commands are still blocked on an unsignaled
            // event. Querying timing here must not wait or report a sample.
            CHECK(hue_metal_frame_gpu_ns(ring)==0);
            gate.signaledValue=1;
            CHECK(result==RHI_SKIP && !blocked);
            // Gate opens above; no asynchronous sample is required yet.
            for(int j=0;j<3;j++){[commands[j] waitUntilCompleted];CHECK(commands[j].status==MTLCommandBufferStatusCompleted);}
            uint64_t latest=(uint64_t)((commands[2].GPUEndTime-commands[2].GPUStartTime)*1e9);
            CHECK(latest>0&&hue_metal_frame_gpu_ns(ring)==latest);
        }
        CHECK(hue_metal_frame_begin(ring,&commands[i])==RHI_OK);
        [commands[i] retain];
        HueMetalFrameSpan padding,span,invalid,fill,spill,small,small_tail;
        CHECK(hue_metal_frame_alloc(ring,4,4,&padding)==RHI_OK);
        CHECK(hue_metal_frame_alloc(ring,16,256,&span)==RHI_OK);
        CHECK(span.offset==256 && span.size==16 && (uintptr_t)span.cpu%256==0);
        CHECK(span.cpu==(unsigned char*)span.buffer.contents+span.offset);
        CHECK(hue_metal_frame_available(ring)==4096-272);
        CHECK(hue_metal_frame_alloc(ring,4096,256,&invalid)==RHI_ERROR_LIMIT && !invalid.cpu);
        CHECK(hue_metal_frame_alloc(ring,4,3,&invalid)==RHI_ERROR_INVALID_ARGUMENT && !invalid.cpu);
        CHECK(hue_metal_frame_available(ring)==4096-272);
        float*color=span.cpu;
        color[0]=(float)(i+1)*0.25f;color[1]=0.5f;color[2]=0.0f;color[3]=1.0f;
        buffers[i]=span.buffer;addresses[i]=span.cpu;
        if(i<3) for(int j=0;j<i;j++)CHECK(buffers[j]!=buffers[i] && addresses[j]!=addresses[i]);
        else CHECK(buffers[0]==buffers[i] && addresses[0]==addresses[i]);
        // Saturate the original primary span, then exercise the optional
        // spill route. Strict allocation must still respect the old limit.
        CHECK(hue_metal_frame_alloc(ring,4096-272,1,&fill)==RHI_OK);
        CHECK(hue_metal_frame_available(ring)==0);
        CHECK(hue_metal_frame_alloc(ring,16,1,&invalid)==RHI_ERROR_LIMIT&&!invalid.cpu);
        CHECK(hue_metal_frame_alloc_growing(ring,4608,256,16384,&spill)==RHI_OK&&spill.offset==0);
        CHECK(hue_metal_frame_alloc_growing(ring,1024,256,16384,&small)==RHI_OK&&small.offset==0&&small.buffer!=spill.buffer);
        CHECK(hue_metal_frame_alloc_growing(ring,16,256,16384,&small_tail)==RHI_OK&&small_tail.buffer==small.buffer&&small_tail.offset==1024);
        CHECK(hue_metal_frame_alloc_growing(ring,16384,256,16384,&invalid)==RHI_ERROR_LIMIT&&!invalid.cpu);
        CHECK(hue_metal_frame_alloc_growing(ring,16,3,16384,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid.cpu);
        CHECK(hue_metal_frame_alloc_growing(ring,16,256,16384,&invalid)==RHI_OK&&invalid.buffer==small.buffer&&invalid.offset==1280);
        spill_buffers[i]=spill.buffer;spill_addresses[i]=spill.cpu;small_buffers[i]=small.buffer;
        if(i<3)for(int j=0;j<i;j++)CHECK(spill_buffers[i]!=spill_buffers[j]&&spill_addresses[i]!=spill_addresses[j]&&small_buffers[i]!=small_buffers[j]);
        else CHECK(spill_buffers[i]==spill_buffers[0]&&spill_addresses[i]==spill_addresses[0]&&small_buffers[i]==small_buffers[0]);
        float*spill_color=spill.cpu;
        spill_color[0]=0.0f;spill_color[1]=(float)(i+1)*0.25f;spill_color[2]=0.5f;spill_color[3]=1.0f;
        if(i<3)[commands[i] encodeWaitForEvent:gate value:1];
        targets[i]=[d newTextureWithDescriptor:t];CHECK(targets[i]);
        MTLRenderPassDescriptor*r=[MTLRenderPassDescriptor renderPassDescriptor];
        r.colorAttachments[0].texture=targets[i];r.colorAttachments[0].loadAction=MTLLoadActionClear;r.colorAttachments[0].storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder>enc=[commands[i] renderCommandEncoderWithDescriptor:r];CHECK(enc);
        [enc setRenderPipelineState:state];
        [enc setFragmentBuffer:span.buffer offset:span.offset atIndex:29];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];
        spill_targets[i]=[d newTextureWithDescriptor:t];CHECK(spill_targets[i]);
        r.colorAttachments[0].texture=spill_targets[i];
        enc=[commands[i] renderCommandEncoderWithDescriptor:r];CHECK(enc);
        [enc setRenderPipelineState:state];
        [enc setFragmentBuffer:spill.buffer offset:spill.offset atIndex:29];
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];
        CHECK(hue_metal_frame_submit(ring)==RHI_OK);
        CHECK(hue_metal_frame_alloc(ring,16,16,&invalid)==RHI_ERROR_INVALID_STATE);
    }
    [commands[3] waitUntilCompleted];CHECK(commands[3].status==MTLCommandBufferStatusCompleted);
    uint64_t latest=(uint64_t)((commands[3].GPUEndTime-commands[3].GPUStartTime)*1e9);
    CHECK(latest>0&&hue_metal_frame_gpu_ns(ring)==latest);
    unsigned char pixels[64*64*4];
    const unsigned char expected[4]={64,128,191,255};
    for(int i=0;i<4;i++){
        [targets[i] getBytes:pixels bytesPerRow:64*4 fromRegion:MTLRegionMake2D(0,0,64,64) mipmapLevel:0];
        for(int j=0;j<64*64;j++){
            unsigned char*c=pixels+j*4;
            CHECK(c[0]==expected[i]&&c[1]==128&&c[2]==0&&c[3]==255);
        }
        [spill_targets[i] getBytes:pixels bytesPerRow:64*4 fromRegion:MTLRegionMake2D(0,0,64,64) mipmapLevel:0];
        for(int j=0;j<64*64;j++){
            unsigned char*c=pixels+j*4;
            CHECK(c[0]==0&&c[1]==expected[i]&&c[2]==128&&c[3]==255);
        }
        [commands[i] release];[targets[i] release];[spill_targets[i] release];
    }
    id<MTLCommandBuffer>cancelled=nil;CHECK(hue_metal_frame_begin(ring,&cancelled)==RHI_OK);
    // New workload on a retired slot must reclaim both old smaller unused
    // pages without changing any still-encoded span on failure.
    HueMetalFrameSpan filled,big,tail,rejected;
    CHECK(hue_metal_frame_alloc(ring,4096,256,&filled)==RHI_OK);
    // Force the exact new allocation to fail after it planned reclamation.
    // Restore the real Metal implementation even if the assertion fails.
    Method create=class_getInstanceMethod([d class],@selector(newBufferWithLength:options:));CHECK(create);
    real_new_buffer=method_setImplementation(create,(IMP)refuse_one_size);CHECK(real_new_buffer);
    rhi_result_t failure=hue_metal_frame_alloc_growing(ring,10240,256,16384,&rejected);
    method_setImplementation(create,real_new_buffer);
    CHECK(failure==RHI_ERROR_OUT_OF_MEMORY&&refused_allocations==1&&!rejected.cpu);
    CHECK(hue_metal_frame_alloc_growing(ring,4608,256,16384,&big)==RHI_OK&&big.buffer==spill_buffers[1]);
    CHECK(hue_metal_frame_alloc_growing(ring,1024,256,16384,&tail)==RHI_OK&&tail.buffer==small_buffers[1]);
    CHECK(hue_metal_frame_cancel(ring)==RHI_OK);
    CHECK(hue_metal_frame_begin(ring,&cancelled)==RHI_OK);
    CHECK(hue_metal_frame_alloc(ring,4096,256,&filled)==RHI_OK);
    CHECK(hue_metal_frame_alloc_growing(ring,10240,256,16384,&big)==RHI_OK);
    memset(big.cpu,0x5a,big.size);
    CHECK(hue_metal_frame_alloc_growing(ring,2049,1,16384,&rejected)==RHI_ERROR_LIMIT&&!rejected.cpu);
    CHECK(hue_metal_frame_alloc_growing(ring,2048,256,16384,&tail)==RHI_OK&&tail.buffer!=big.buffer);
    CHECK(((unsigned char*)big.cpu)[0]==0x5a&&((unsigned char*)big.cpu)[big.size-1]==0x5a);
    CHECK(hue_metal_frame_alloc_growing(ring,1,1,16384,&rejected)==RHI_ERROR_LIMIT&&!rejected.cpu);
    CHECK(hue_metal_frame_cancel(ring)==RHI_OK);
    CHECK(hue_metal_frame_gpu_ns(ring)==latest);
    hue_metal_frame_ring_destroy(ring);
    // Independently hit the page-count bound with ample remaining byte
    // budget; SIZE_MAX and invalid alignment cannot disturb earlier spans.
    ring=hue_metal_frame_ring_create(d,q,4096,2);CHECK(ring);
    CHECK(hue_metal_frame_begin(ring,&cancelled)==RHI_OK);
    CHECK(hue_metal_frame_alloc(ring,4096,256,&filled)==RHI_OK);
    HueMetalFrameSpan page[16];
    for(unsigned i=0;i<16;i++){
        CHECK(hue_metal_frame_alloc_growing(ring,4096,256,128*1024,&page[i])==RHI_OK);
        memset(page[i].cpu,(int)i,4096);
    }
    CHECK(hue_metal_frame_alloc_growing(ring,4096,256,128*1024,&rejected)==RHI_ERROR_LIMIT&&!rejected.cpu);
    CHECK(hue_metal_frame_alloc_growing(ring,SIZE_MAX,256,128*1024,&rejected)==RHI_ERROR_LIMIT&&!rejected.cpu);
    for(unsigned i=0;i<16;i++)CHECK(((unsigned char*)page[i].cpu)[4095]==i);
    CHECK(hue_metal_frame_cancel(ring)==RHI_OK);
    hue_metal_frame_ring_destroy(ring);
    printf("PASS 16 spill-page bound with remaining byte budget, overflow refused\n");
    printf("PASS 16384 pixels, 3 in-flight slots protected, same mapped address reused, no staging copies\n");
    printf("PASS 16384 spill pixels, 3 gated slots, retained page reuse, OOM rollback and larger workload reclamation, exact capacity refusal\n");return 0;
} }
