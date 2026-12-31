#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <objc/runtime.h>
#include <sys/mman.h>
#include <unistd.h>
#include "hue_bridge.c"
#include "rhi_metal.h"
#include <stdio.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
extern int32_t hue_render_reload_pipeline(void*,const char*,uint64_t,const struct PipelineState*,uint32_t*);
static uint32_t legacy_live(void*state,uint32_t handle){(void)state;return handle==1;}
static int abi_probe(void){
    size_t page=(size_t)getpagesize();
    char*memory=mmap(NULL,page*2,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANON,-1,0);CHECK(memory!=MAP_FAILED);
    CHECK(!mprotect(memory+page,page,PROT_NONE));
    // A genuinely short old extension ends immediately before an inaccessible page.
    const size_t sizes[]={sizeof(rhi_backend_t),offsetof(rhi_backend_ext_t,texture_chain),
      offsetof(rhi_backend_ext_t,draw_indexed),offsetof(rhi_backend_ext_t,create_raster_pipeline),
      offsetof(rhi_backend_ext_t,update_buffer),offsetof(rhi_backend_ext_t,create_target_raster_pipeline),
      offsetof(rhi_backend_ext_t,spirv_file_reload),offsetof(rhi_backend_ext_t,cache_identity),offsetof(rhi_backend_ext_t,resident_compute),offsetof(rhi_backend_ext_t,compacted_draw),sizeof(rhi_backend_ext_t)};
    for(uint32_t version=1;version<=11;++version){
        rhi_backend_ext_t*backend=(void*)(memory+page-sizes[version-1]);
        memset(backend,0,sizes[version-1]);backend->core.abi_version=version;
        if(version>1)backend->pipeline_live=legacy_live;
        rhi_t fake={.backend=&backend->core};uint32_t current=0;
        CHECK(hue_render_reload_ready(&fake)==(version>1&&version<8?RHI_OK:RHI_ERROR_UNSUPPORTED));
        CHECK(hue_render_replace_pipeline(&fake,&current,1)==(version>1?RHI_OK:RHI_ERROR_UNSUPPORTED));
        CHECK(current==(version>1?1u:0u));
        rhi_cache_identity_t value;
        memset(&value,0xa5,sizeof value);
        CHECK(rhi_cache_identity(&fake,&value)==RHI_ERROR_UNSUPPORTED);
        const rhi_cache_identity_t zero={0};
        CHECK(!memcmp(&value,&zero,sizeof value));
        rhi_resident_limits_t resident,empty={0};memset(&resident,0xa5,sizeof resident);
        CHECK(rhi_resident_limits(&fake,&resident)==RHI_ERROR_UNSUPPORTED&&!memcmp(&resident,&empty,sizeof resident));
        if(version>=8){backend->spirv_file_reload=1;CHECK(hue_render_reload_ready(&fake)==RHI_OK);}
    }
    rhi_backend_t bad={.abi_version=RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION+1};rhi_device_desc_t desc={.backend=&bad};rhi_t*unknown=NULL;
    CHECK(rhi_init(&desc,&unknown)==RHI_ERROR_UNSUPPORTED&&!unknown);
    CHECK(!munmap(memory,page*2));return 0;
}
static IMP real_command;
static id<MTLSharedEvent> gate;
static id<MTLCommandBuffer> held;
static id<MTLCommandBuffer> gate_command(id self,SEL op){
    id<MTLCommandBuffer>command=((id<MTLCommandBuffer>(*)(id,SEL))real_command)(self,op);
    if(!held){[command encodeWaitForEvent:gate value:1];held=[command retain];}
    return command;
}
typedef struct{uint32_t texture,sampler,padding[2];float ink[4];} Draw;
static int record(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,const Draw*draw){
    const float clear[]={0,0,0,0};
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK);CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK);
    CHECK(rhi_push_constants(r,draw,sizeof(*draw))==RHI_OK);CHECK(rhi_draw(r,3,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK);return 0;
}
static int pixels(rhi_t*r,rhi_target_t target,const uint8_t*expected){
    uint8_t px[64*64*4];rhi_target_readback_desc_t rd={px,sizeof(px),64*4};CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
    for(unsigned i=0;i<64*64;++i)CHECK(!memcmp(px+i*4,expected,4));return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);BOOL force=argc==8;
    CHECK(!abi_probe());
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];CHECK(direct&&native);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL,*other=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&rhi_init(&desc,&other)==RHI_OK);
    rhi_cache_identity_t unsupported,zero_identity={0};
    memset(&unsupported,0xa5,sizeof unsupported);
    CHECK(rhi_cache_identity(r,&unsupported)==RHI_ERROR_UNSUPPORTED&&!memcmp(&unsupported,&zero_identity,sizeof unsupported));
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();CHECK(device&&device.argumentBuffersSupport==MTLArgumentBuffersTier2);
    rhi_metal_shader_t v={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=sizeof(Draw),.bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t f=v;f.entry=argv[3];f.bindless_entry=argv[6];
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t shader={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.auto_bind=bindings,.auto_bind_count=2,.push_size=sizeof(Draw)};
    rhi_raster_state_t opaque={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW},add=opaque;add.blend_mode=RHI_BLEND_ADDITIVE;
    rhi_pipeline_t old=0,next=0,foreign=0,stale=0;CHECK(rhi_create_raster_pipeline(r,&shader,&opaque,&old)==RHI_OK);
    CHECK(rhi_create_raster_pipeline(r,&shader,&add,&next)==RHI_OK);
    CHECK(rhi_create_raster_pipeline(other,&shader,&add,&foreign)==RHI_OK);
    CHECK(rhi_create_raster_pipeline(r,&shader,&opaque,&stale)==RHI_OK&&rhi_destroy_pipeline(r,stale)==RHI_OK);
    CHECK(rhi_metal_pipeline_binding_mode(r,old)==(force?0:1)&&rhi_metal_pipeline_binding_mode(r,next)==(force?0:1));
    const uint8_t white[]={255,255,255,255};rhi_texture_desc_t td={1,1,white};rhi_texture_t tex=0;CHECK(rhi_create_texture(r,&td,&tex)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    Draw draw={tex,sampler,{0,0},{1,0,0,64.f/255.f}};
    rhi_target_desc_t tdesc={64,64,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t a=0,b=0;rhi_texture_t unused=0;
    CHECK(rhi_create_target(r,&tdesc,&a,&unused)==RHI_OK&&rhi_create_target(r,&tdesc,&b,&unused)==RHI_OK);
    uint32_t current=old,invalid=stale;
    CHECK(hue_render_reload_ready(r)==RHI_ERROR_UNSUPPORTED);
    struct PipelineState state={0};CHECK(hue_render_reload_pipeline(r,"/no-such-file.hsp",0,&state,&current)==RHI_ERROR_UNSUPPORTED&&current==old);
    CHECK(hue_render_replace_pipeline(r,&current,0)==RHI_ERROR_INVALID_ARGUMENT&&current==old);
    CHECK(hue_render_replace_pipeline(r,&current,old)==RHI_ERROR_INVALID_ARGUMENT&&current==old);
    CHECK(hue_render_replace_pipeline(r,&current,foreign)==RHI_ERROR_INVALID_HANDLE&&current==old);
    CHECK(hue_render_replace_pipeline(r,&current,tex)==RHI_ERROR_INVALID_HANDLE&&current==old);
    CHECK(hue_render_replace_pipeline(r,&current,stale)==RHI_ERROR_INVALID_HANDLE&&current==old);
    CHECK(hue_render_replace_pipeline(r,&invalid,next)==RHI_ERROR_INVALID_HANDLE&&invalid==stale);
    // Test-only interception gates a genuine first command buffer. No GPU
    // completion or resource teardown can occur before replacement succeeds.
    gate=[device newSharedEvent];CHECK(gate);id<MTLCommandQueue>q=[device newCommandQueue];CHECK(q);
    Method method=class_getInstanceMethod([q class],@selector(commandBuffer));CHECK(method);
    real_command=method_setImplementation(method,(IMP)gate_command);CHECK(real_command);
    rhi_result_t begin=rhi_begin_frame(r);method_setImplementation(method,real_command);CHECK(begin==RHI_OK&&held);
    CHECK(hue_render_replace_pipeline(r,&current,next)==RHI_ERROR_INVALID_STATE&&current==old);
    CHECK(!record(r,a,current,&draw)&&rhi_end_frame(r)==RHI_OK);
    CHECK(held.status!=MTLCommandBufferStatusCompleted);
    CHECK(hue_render_replace_pipeline(r,&current,next)==RHI_OK&&current==next);
    CHECK(held.status!=MTLCommandBufferStatusCompleted&&rhi_metal_pipeline_binding_mode(r,old)==-1);
    CHECK(rhi_destroy_pipeline(r,old)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,b,clear)==RHI_OK&&rhi_set_pipeline(r,old)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_set_pipeline(r,current)==RHI_OK&&rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    gate.signaledValue=1;[held waitUntilCompleted];CHECK(held.status==MTLCommandBufferStatusCompleted);
    uint8_t before[]={255,0,0,64},after[]={64,0,0,64};CHECK(!pixels(r,a,before)&&!pixels(r,b,after));
    [held release];[gate release];[q release];[device release];
    rhi_shutdown(other);rhi_shutdown(r);printf("PASS 8192 exact replacement pixels, gated in-flight retirement, legacy ABI guard page, mode=%s\n",force?"direct":"native");return 0;
}}
