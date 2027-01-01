#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunused-function"
#include "common.h"
#pragma clang diagnostic pop
#include <stdatomic.h>
#include <stdio.h>
extern void *hue_window_create(const char*,uint32_t,uint32_t,int32_t*);
extern uint64_t hue_window_native_window(void*);
extern uint8_t hue_window_set_size(void*,uint32_t,uint32_t);
extern uint8_t hue_window_set_visible(void*,uint8_t);
extern uint8_t hue_window_request_close(void*);
extern uint8_t hue_window_poll_input(void*,struct HueInputEvent*);
extern void hue_window_close(void*);
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct {
    id<MTLBuffer> pixels;
    id<MTLCommandBuffer> command;
    size_t width,height,pitch;
    _Atomic uint32_t presented;
    _Atomic uint32_t timestamp_ok;
    uint32_t submitted;
    MTLPixelFormat pixel_format;
    BOOL framebuffer_only;
    id<MTLSharedEvent> pending_gate;
} Witness;
static void observe(void*user,void*drawable,void*command){
    Witness*w=user;id<CAMetalDrawable>d=drawable;id<MTLCommandBuffer>cmd=command;
    if(w->pending_gate){[cmd encodeWaitForEvent:w->pending_gate value:1];return;}
    id<MTLTexture>t=d.texture;
    w->width=t.width;w->height=t.height;w->pitch=(t.width*4+255)&~(size_t)255;
    w->framebuffer_only=t.framebufferOnly;w->pixel_format=t.pixelFormat;
    w->command=[cmd retain];w->submitted++;
    if(!w->framebuffer_only){
        w->pixels=[t.device newBufferWithLength:w->pitch*t.height options:MTLResourceStorageModeShared];
        id<MTLBlitCommandEncoder>blit=[cmd blitCommandEncoder];
        [blit copyFromTexture:t sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0,0,0) sourceSize:MTLSizeMake(t.width,t.height,1) toBuffer:w->pixels destinationOffset:0 destinationBytesPerRow:w->pitch destinationBytesPerImage:w->pitch*t.height];
        [blit endEncoding];
    }
    [d addPresentedHandler:^(id<MTLDrawable> presented){
        if(presented.presentedTime>0)atomic_fetch_add(&w->timestamp_ok,1);
        atomic_fetch_add(&w->presented,1);
    }];
}
static void pump(void *window){
    struct HueInputEvent e;while(hue_window_poll_input(window,&e)){}
    [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
}
static int prove_frame(void *window,rhi_t*r,rhi_pipeline_t pipe,rhi_pipeline_t hdr_pipe,Witness*w,size_t width,size_t height,unsigned frame){
    // Core Animation can drop a valid early drawable while a newly shown
    // window becomes composited. Never count a zero timestamp as presentation;
    // retry a bounded number of fully pixel-checked submissions instead.
    for(unsigned attempt=0;attempt<8;++attempt){
    uint32_t submitted=w->submitted+1;
    float ink[]={1,0.25,0.5,1};
    rhi_pass_desc_t pass={{0,0,0,1}};
    rhi_result_t result=RHI_SKIP;
    for(int i=0;i<100&&result==RHI_SKIP;++i){pump(window);result=rhi_begin_frame(r);}
    CHECK(result==RHI_OK);
    CHECK(rhi_begin_pass(r,&pass)==RHI_OK);
    CHECK(rhi_set_pipeline(r,hdr_pipe)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,pipe)==RHI_OK);
    CHECK(rhi_push_constants(r,ink,sizeof(ink))==RHI_OK);
    const uint32_t dummy[]={999,999,999},indices[]={99,0,1,2};
    rhi_buffer_t pad=0,index=0;
    CHECK(rhi_upload_buffer(r,dummy,sizeof(dummy),&pad)==RHI_OK);
    CHECK(rhi_upload_buffer(r,indices,sizeof(indices),&index)==RHI_OK);
    CHECK(rhi_draw_indexed(r,index,3,1,0,1,0)==RHI_OK);
    /* Equal depth must fail LESS, leaving the first color intact. */
    float occluded[]={0,1,0,1};
    CHECK(rhi_push_constants(r,occluded,sizeof(occluded))==RHI_OK);
    CHECK(rhi_draw_indexed(r,index,3,1,0,1,0)==RHI_OK);
    CHECK(rhi_end_pass(r)==RHI_OK);
    CHECK(rhi_end_frame(r)==RHI_OK);
    CHECK(w->submitted==submitted&&w->width==width&&w->height==height&&w->command);
    CHECK(w->framebuffer_only ? !w->pixels : w->pixels!=nil);
    CHECK(w->pixel_format==MTLPixelFormatBGRA8Unorm_sRGB);
    [w->command waitUntilCompleted];CHECK(w->command.status==MTLCommandBufferStatusCompleted);
    const unsigned char *p=w->pixels.contents;
    if(!w->framebuffer_only)for(size_t y=0;y<height;++y)for(size_t x=0;x<width;++x){
        const unsigned char*c=p+y*w->pitch+x*4;
        CHECK(abs((int)c[0]-188)<=1&&abs((int)c[1]-137)<=1&&c[2]==255&&c[3]==255);
    }
    for(int i=0;i<300&&atomic_load(&w->presented)<submitted;++i)pump(window);
    CHECK(atomic_load(&w->presented)==submitted);
    [w->command release];w->command=nil;[w->pixels release];w->pixels=nil;
    if(atomic_load(&w->timestamp_ok)<frame){pump(window);continue;}
    CHECK(atomic_load(&w->timestamp_ok)==frame);
    printf("PASS frame %u %zux%zu %s and actual presentation timestamp\n",frame,width,height,w->framebuffer_only?"framebuffer-only":"exact BGRA pixels");
    return 0;
    }
    CHECK(0 && "no positively presented drawable after eight attempts");
    return 1;
}
/* A pending prior command is held with a real Metal shared event between
 * frames. The second frame must encode an ordered index write even though
 * the storage is shared. Never leave the gate blocked on a failing assertion. */
static int prove_pending_update(rhi_t*r,rhi_pipeline_t pipe,uint32_t kernel,Witness*w){
    uint32_t indices[]={0,1,2},degenerate[]={0,0,0};
    const float ink[]={1,0,0,1},clear[]={0,0,0,1};
    rhi_buffer_desc_t bd={sizeof(indices),indices};rhi_buffer_t index=0;
    rhi_target_desc_t td={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t before=0,after=0;rhi_texture_t unused=0;
    CHECK(rhi_create_buffer(r,&bd,&index)==RHI_OK);
    CHECK(rhi_create_target(r,&td,&before,&unused)==RHI_OK&&rhi_create_target(r,&td,&after,&unused)==RHI_OK);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();CHECK(device);
    id<MTLSharedEvent>gate=[device newSharedEvent];[device release];CHECK(gate);
    w->pending_gate=gate;
#define GATE_CHECK(x) do{if(!(x)){gate.signaledValue=1;w->pending_gate=nil;[gate release];fprintf(stderr,"gate line %d: %s\n",__LINE__,#x);return 1;}}while(0)
    GATE_CHECK(rhi_begin_frame(r)==RHI_OK);
    GATE_CHECK(rhi_begin_target(r,before,clear)==RHI_OK&&rhi_set_pipeline(r,pipe)==RHI_OK);
    GATE_CHECK(rhi_push_constants(r,ink,sizeof(ink))==RHI_OK);
    GATE_CHECK(rhi_draw_indexed(r,index,3,0,0,1,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);
    rhi_pass_desc_t pass={{0,0,0,1}};
    GATE_CHECK(rhi_begin_pass(r,&pass)==RHI_OK&&rhi_end_pass(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    GATE_CHECK(rhi_begin_frame(r)==RHI_OK);
    uint64_t d0=0,o0=0,d1=0,o1=0;rhi_metal_update_bytes(r,&d0,&o0);
    GATE_CHECK(rhi_update_buffer(r,index,0,degenerate,sizeof(degenerate))==RHI_OK);
    rhi_metal_update_bytes(r,&d1,&o1);
    GATE_CHECK(d1==d0&&o1==o0+sizeof(degenerate));
    GATE_CHECK(rhi_begin_target(r,after,clear)==RHI_OK&&rhi_set_pipeline(r,pipe)==RHI_OK);
    GATE_CHECK(rhi_push_constants(r,ink,sizeof(ink))==RHI_OK);
    GATE_CHECK(rhi_draw_indexed(r,index,3,0,0,1,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    // A delayed real shared-event signal makes completion of the earlier
    // graphics commands impossible until released. The next synchronous
    // compute must be queued behind them, not on an independent queue.
    GATE_CHECK(gate.signaledValue==0);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,100*NSEC_PER_MSEC),dispatch_get_global_queue(QOS_CLASS_DEFAULT,0),^{
        gate.signaledValue=1;
    });
    uint32_t in[]={0,0,0},out[]={99,99,99};
    GATE_CHECK(rhi_run_compute(r,kernel,in,out,3)==RHI_OK);
    GATE_CHECK(gate.signaledValue==1&&out[0]==0&&out[1]==1&&out[2]==2);
    w->pending_gate=nil;[gate release];
#undef GATE_CHECK
    uint8_t pixels[16*16*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),16*4};
    CHECK(rhi_target_readback(r,before,&rd)==RHI_OK);
    for(unsigned i=0;i<16*16;++i)CHECK(pixels[4*i]==255&&pixels[4*i+1]==0&&pixels[4*i+2]==0&&pixels[4*i+3]==255);
    CHECK(rhi_target_readback(r,after,&rd)==RHI_OK);
    for(unsigned i=0;i<16*16;++i)CHECK(pixels[4*i]==0&&pixels[4*i+1]==0&&pixels[4*i+2]==0&&pixels[4*i+3]==255);
    CHECK(rhi_destroy_target(r,before)==RHI_OK&&rhi_destroy_target(r,after)==RHI_OK&&rhi_destroy_buffer(r,index)==RHI_OK);
    puts("PASS pending GPU frame ordered index write, 512 exact RGBA pixels");
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==6);NSData*lib=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];CHECK(lib);
    int32_t status=-1;void*window=hue_window_create("Hue Metal presentation test",128,96,&status);CHECK(window&&status==0);
    Witness witness={0};
    NSWindow*native=(NSWindow*)(uintptr_t)hue_window_native_window(window);
    CHECK(native);
    BOOL original=native.contentView.wantsLayer;
    rhi_metal_surface_t surface={.abi_version=RHI_METAL_SURFACE_ABI_VERSION,.window=native,.readable_drawables=1,.will_present=observe,.user=&witness};
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.backend_user=&surface};
    rhi_t*r=NULL;
    surface.abi_version=0;CHECK(rhi_init(&desc,&r)==RHI_ERROR_INVALID_ARGUMENT&&!r);
    surface.abi_version=RHI_METAL_SURFACE_ABI_VERSION;CHECK(rhi_init(&desc,&r)==RHI_OK);
    [native orderFrontRegardless];
    for(int i=0;i<15;++i)pump(window);
    rhi_metal_shader_t vertex={.library=lib.bytes,.library_size=lib.length,.entry=argv[2],.draw_size=16};
    rhi_metal_shader_t fragment=vertex;fragment.entry=argv[3];
    rhi_pipeline_desc_t p={.vertex={.backend_data=&vertex,.backend_data_size=sizeof(vertex)},.fragment={.backend_data=&fragment,.backend_data_size=sizeof(fragment)},.push_size=16,.depth_test=1};
    rhi_pipeline_t pipe;CHECK(rhi_create_pipeline(r,&p,&pipe)==RHI_OK);
    const rhi_raster_state_t hdr_state={RHI_DEPTH_LESS,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t hdr_pipe=0;CHECK(rhi_create_target_raster_pipeline(r,&p,&hdr_state,RHI_TARGET_FORMAT_RGBA16_FLOAT,&hdr_pipe)==RHI_OK);
    rhi_pipeline_t unorm_pipe=0;CHECK(rhi_create_target_raster_pipeline(r,&p,&hdr_state,RHI_TARGET_FORMAT_RGBA8_UNORM,&unorm_pipe)==RHI_OK);
    rhi_target_desc_t offscreen={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t target; rhi_texture_t texture;
    CHECK(rhi_create_target(r,&offscreen,&target,&texture)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    float clear[]={0,0,0,1},ink[]={1,0.25,0.5,1};
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,pipe)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,unorm_pipe)==RHI_OK);
    CHECK(rhi_push_constants(r,ink,sizeof(ink))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    unsigned char pixels[16*16*4];rhi_target_readback_desc_t read={pixels,sizeof(pixels),16*4};
    CHECK(rhi_target_readback(r,target,&read)==RHI_OK);
    for(size_t i=0;i<16*16;i++){unsigned char*c=pixels+i*4;CHECK(c[0]==255&&c[1]==64&&c[2]==128&&c[3]==255);}
    CHECK(witness.submitted==0&&rhi_destroy_target(r,target)==RHI_OK);
    rhi_target_desc_t hdr_desc={16,16,0,RHI_TARGET_FORMAT_RGBA16_FLOAT};
    CHECK(rhi_create_target(r,&hdr_desc,&target,&texture)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,pipe)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,hdr_pipe)==RHI_OK);
    float hdr_ink[]={4,0.5,0.25,0.5};
    CHECK(rhi_push_constants(r,hdr_ink,sizeof(hdr_ink))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    uint16_t hdr_pixels[16*16*4];rhi_target_readback_desc_t hdr_read={hdr_pixels,sizeof(hdr_pixels),16*8};
    memset(hdr_pixels,0xa5,sizeof(hdr_pixels));
    rhi_target_readback_desc_t short_hdr=hdr_read;short_hdr.size--;
    CHECK(rhi_target_readback(r,target,&short_hdr)==RHI_ERROR_INVALID_ARGUMENT&&hdr_pixels[0]==0xa5a5);
    CHECK(rhi_target_readback(r,target,&hdr_read)==RHI_OK);
    for(unsigned i=0;i<16*16;++i){uint16_t*c=&hdr_pixels[4*i];CHECK(c[0]==0x4400&&c[1]==0x3800&&c[2]==0x3400&&c[3]==0x3800);}
    CHECK(rhi_destroy_target(r,target)==RHI_OK);
    puts("PASS window device offscreen HDR 256 exact binary16 pixels");
    NSData*maplib=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];CHECK(maplib);
    size_t entry=strlen(argv[5])+1,ew=(entry+3)/4,lw=(maplib.length+3)/4,words=5+ew+lw;
    uint32_t*map=calloc(words,4);CHECK(map);
    map[0]=UINT32_C(0x31434d48);map[1]=(uint32_t)maplib.length;map[2]=(uint32_t)entry;map[3]=64;
    memcpy(map+5,argv[5],entry);memcpy(map+5+ew,maplib.bytes,maplib.length);
    uint32_t kernel=0;CHECK(rhi_create_compute(r,map,words*4,64,3,&kernel)==RHI_OK);free(map);
    CHECK(prove_pending_update(r,unorm_pipe,kernel,&witness)==0);
    CHECK(rhi_destroy_compute(r,kernel)==RHI_OK);
    puts("PASS synchronous native compute queued behind shared-event-gated graphics");
    CHECK(prove_frame(window,r,pipe,hdr_pipe,&witness,128,96,1)==0);
    CHECK(hue_window_set_size(window,176,104));
    CHECK(prove_frame(window,r,pipe,hdr_pipe,&witness,176,104,2)==0);
    CHECK(hue_window_set_visible(window,0));pump(window);
    CHECK(rhi_begin_frame(r)==RHI_SKIP);
    CHECK(hue_window_set_visible(window,1));
    CHECK(prove_frame(window,r,pipe,hdr_pipe,&witness,176,104,3)==0);
    CHECK(hue_window_request_close(window));pump(window);
    CHECK(rhi_begin_frame(r)==RHI_SKIP);
    CHECK(rhi_destroy_pipeline(r,pipe)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,hdr_pipe)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,unorm_pipe)==RHI_OK);
    rhi_shutdown(r);CHECK(native.contentView.wantsLayer==original);
    hue_window_close(window);
    // Recreate from a new real Hue NSWindow using the normal framebuffer-only
    // surface, with no GPU readback or blit. The timestamp still proves present.
    window=hue_window_create("Hue Metal recreation test",96,80,&status);CHECK(window&&status==0);
    native=(NSWindow*)(uintptr_t)hue_window_native_window(window);
    surface.window=native;surface.readable_drawables=0;
    CHECK(rhi_init(&desc,&r)==RHI_OK);
    [native orderFrontRegardless];for(int i=0;i<15;++i)pump(window);
    CHECK(rhi_create_pipeline(r,&p,&pipe)==RHI_OK);
    CHECK(rhi_create_target_raster_pipeline(r,&p,&hdr_state,RHI_TARGET_FORMAT_RGBA16_FLOAT,&hdr_pipe)==RHI_OK);
    CHECK(prove_frame(window,r,pipe,hdr_pipe,&witness,96,80,4)==0&&witness.framebuffer_only);
    rhi_shutdown(r);hue_window_close(window);
    puts("PASS native Cocoa Metal RHI: 4 presented frames, resize, hide/show, close, teardown, recreate");return 0;
}}
