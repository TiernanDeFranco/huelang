#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "metal_frame_ring.h"
#include <stdio.h>
#include <stdint.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"frame ring line %d failed: %s\n",__LINE__,#x); return __LINE__;} } while(0)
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
    id<MTLTexture>targets[4];id<MTLCommandBuffer>commands[4];id<MTLBuffer>buffers[4];void*addresses[4];
    HueMetalFrameRing*ring=hue_metal_frame_ring_create(d,q,4096,3);CHECK(ring);
    id<MTLSharedEvent>gate=[d newSharedEvent]; CHECK(gate);
    for(int i=0;i<4;i++) {
        if(i==3){
            // Deterministically hold three submissions in flight. A fourth
            // frame must not recycle any CPU/GPU memory before completion.
            id<MTLCommandBuffer>blocked=nil; rhi_result_t result=hue_metal_frame_begin(ring,&blocked);
            gate.signaledValue=1;
            CHECK(result==RHI_SKIP && !blocked);
            // Gate opens above; no asynchronous sample is required yet.
            for(int j=0;j<3;j++){[commands[j] waitUntilCompleted];CHECK(commands[j].status==MTLCommandBufferStatusCompleted);}
            uint64_t latest=(uint64_t)((commands[2].GPUEndTime-commands[2].GPUStartTime)*1e9);
            CHECK(latest>0&&hue_metal_frame_gpu_ns(ring)==latest);
        }
        CHECK(hue_metal_frame_begin(ring,&commands[i])==RHI_OK);
        [commands[i] retain];
        HueMetalFrameSpan padding,span,invalid;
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
        if(i<3)[commands[i] encodeWaitForEvent:gate value:1];
        targets[i]=[d newTextureWithDescriptor:t];CHECK(targets[i]);
        MTLRenderPassDescriptor*r=[MTLRenderPassDescriptor renderPassDescriptor];
        r.colorAttachments[0].texture=targets[i];r.colorAttachments[0].loadAction=MTLLoadActionClear;r.colorAttachments[0].storeAction=MTLStoreActionStore;
        id<MTLRenderCommandEncoder>enc=[commands[i] renderCommandEncoderWithDescriptor:r];CHECK(enc);
        [enc setRenderPipelineState:state];
        [enc setFragmentBuffer:span.buffer offset:span.offset atIndex:29];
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
        [commands[i] release];[targets[i] release];
    }
    id<MTLCommandBuffer>cancelled=nil;CHECK(hue_metal_frame_begin(ring,&cancelled)==RHI_OK);CHECK(hue_metal_frame_cancel(ring)==RHI_OK);
    CHECK(hue_metal_frame_gpu_ns(ring)==latest);
    hue_metal_frame_ring_destroy(ring);
    printf("PASS 16384 pixels, 3 in-flight slots protected, same mapped address reused, no staging copies\n");return 0;
} }
