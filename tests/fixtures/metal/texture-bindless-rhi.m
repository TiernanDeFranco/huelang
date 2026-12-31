#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);
    BOOL force=argc==8;
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];
    CHECK(direct&&native);
    rhi_device_desc_t d={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();BOOL tier2=device.argumentBuffersSupport==MTLArgumentBuffersTier2;[device release];
    CHECK(rhi_is_bindless(r)==(tier2&&!force));
    rhi_metal_shader_t vertex={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=32,
        .bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t fragment=vertex;fragment.entry=argv[3];fragment.bindless_entry=argv[6];
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t p={.vertex={.backend_data=&vertex,.backend_data_size=sizeof(vertex)},.fragment={.backend_data=&fragment,.backend_data_size=sizeof(fragment)},.auto_bind=bindings,.auto_bind_count=2,.push_size=32};
    rhi_pipeline_t pipeline;CHECK(rhi_create_pipeline(r,&p,&pipeline)==RHI_OK);
    unsigned char red[]={255,0,0,255},blue[]={0,0,255,255};
    rhi_texture_desc_t td={1,1,red};rhi_texture_t t[2];
    CHECK(rhi_create_texture(r,&td,&t[0])==RHI_OK);td.rgba8=blue;CHECK(rhi_create_texture(r,&td,&t[1])==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t s[2];
    CHECK(rhi_create_sampler(r,&sd,&s[0])==RHI_OK);sd.filter=RHI_FILTER_LINEAR;CHECK(rhi_create_sampler(r,&sd,&s[1])==RHI_OK);
    rhi_target_desc_t target_desc={64,64,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t target;rhi_texture_t unused;
    CHECK(rhi_create_target(r,&target_desc,&target,&unused)==RHI_OK);
    struct {uint32_t texture,sampler,padding[2];float ink[4];} payload={t[0],s[0],{0,0},{1,1,1,1}};
    const float clear[]={0,0,0,1};
    unsigned char pixels[64*64*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),64*4};
    for(unsigned i=0;i<4;++i){
        CHECK(rhi_begin_frame(r)==RHI_OK);
        CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
        CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK);
        payload.texture=t[i%2];payload.sampler=s[(i/2)%2];
        CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
        CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
        for(unsigned q=0;q<64*64;++q){unsigned char*c=pixels+q*4;CHECK(c[0]==(i%2?0:255)&&c[1]==0&&c[2]==(i%2?255:0)&&c[3]==255);}
    }
    // Submit three distinct producer command buffers without readback or CPU
    // waiting. Destroy texture/sampler handles before collecting any result.
    // Retained indirect resources and per-frame tables must outlive submission.
    rhi_target_t flight[3];
    for(unsigned i=0;i<3;++i)CHECK(rhi_create_target(r,&target_desc,&flight[i],&unused)==RHI_OK);
    for(unsigned i=0;i<3;++i){
        CHECK(rhi_begin_frame(r)==RHI_OK);
        CHECK(rhi_begin_target(r,flight[i],clear)==RHI_OK);
        CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK);
        payload.texture=t[i%2];payload.sampler=s[i%2];
        CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    }
    CHECK(rhi_destroy_texture(r,t[0])==RHI_OK);
    CHECK(rhi_destroy_texture(r,t[1])==RHI_OK);
    CHECK(rhi_destroy_sampler(r,s[0])==RHI_OK);
    CHECK(rhi_destroy_sampler(r,s[1])==RHI_OK);
    for(unsigned i=0;i<3;++i){
        CHECK(rhi_target_readback(r,flight[i],&rd)==RHI_OK);
        for(unsigned q=0;q<64*64;++q){unsigned char*c=pixels+q*4;CHECK(c[0]==(i%2?0:255)&&c[1]==0&&c[2]==(i%2?255:0)&&c[3]==255);}
        CHECK(rhi_destroy_target(r,flight[i])==RHI_OK);
    }
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,pipeline)==RHI_OK);
    payload.texture=t[0];CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    rhi_shutdown(r);printf("PASS compiled HueSL texture/sampler 28672 exact RGBA pixels mode=%s Tier2=%u\n",tier2&&!force?"native argument tables":"direct",(unsigned)tier2);return 0;
}}
