#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
enum{SIDE=32,PIXELS=SIDE*SIDE};
typedef struct {uint32_t texture,sampler,padding[2];float ink[4];} Draw;
static uint16_t half_bits(float value){
    _Float16 half=(_Float16)value;uint16_t bits;memcpy(&bits,&half,sizeof(bits));return bits;
}
static int render_layers(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,
                         Draw*d,const float clear[4],const float (*inks)[4],unsigned layers){
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,wrong)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK);
    for(unsigned i=0;i<layers;++i){
        memcpy(d->ink,inks[i],sizeof(d->ink));
        CHECK(rhi_push_constants(r,d,sizeof(*d))==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK);
    }
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}
static int rgba8_oracle(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,Draw*d){
    const float clear[4]={32.f/255.f,64.f/255.f,96.f/255.f,16.f/255.f};
    const float inks[4][4]={{1,1,1,0},{1,0,1,64.f/255.f},{0,1,1,128.f/255.f},{1,0,0,1}};
    // Every layer deliberately distinguishes weighted vs unweighted source
    // and additive destination vs ordinary source-over. Unorm clamps.
    const uint8_t expected[4][4]={{32,64,96,16},{96,64,160,80},{96,192,255,208},{255,192,255,255}};
    for(unsigned n=1;n<=4;++n){
        CHECK(render_layers(r,target,pipeline,wrong,d,clear,inks,n)==0);
        uint8_t pixels[PIXELS*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),SIDE*4};
        CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
        for(unsigned i=0;i<PIXELS;++i){
            if(memcmp(pixels+i*4,expected[n-1],4)){
                uint8_t*p=pixels+i*4;fprintf(stderr,"RGBA8 stage %u pixel %u is %u %u %u %u\n",n,i,p[0],p[1],p[2],p[3]);return 1;
            }
        }
    }
    return 0;
}
static int hdr_oracle(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,Draw*d){
    const float clear[4]={0.25f,0.125f,0.5f,0.125f};
    const float inks[3][4]={{9,6,3,0},{4,2,0.5f,0.25f},{2,4,0.5f,0.5f}};
    // Exact binary fractions; HDR RGB above one must not be clipped.
    const float expected[3][4]={{0.25f,0.125f,0.5f,0.125f},{1.25f,0.625f,0.625f,0.375f},{2.25f,2.625f,0.875f,0.875f}};
    for(unsigned n=1;n<=3;++n){
        CHECK(render_layers(r,target,pipeline,wrong,d,clear,inks,n)==0);
        uint16_t pixels[PIXELS*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),SIDE*8};
        CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
        uint16_t want[4];for(unsigned lane=0;lane<4;++lane)want[lane]=half_bits(expected[n-1][lane]);
        for(unsigned i=0;i<PIXELS;++i)CHECK(!memcmp(pixels+i*4,want,sizeof(want)));
    }
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);BOOL force=argc==8;
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];
    CHECK(direct&&native);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();CHECK(device&&device.argumentBuffersSupport==MTLArgumentBuffersTier2);[device release];
    rhi_metal_shader_t v={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=sizeof(Draw),
        .bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t f=v;f.entry=argv[3];f.bindless_entry=argv[6];
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t shader={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.auto_bind=bindings,.auto_bind_count=2,.push_size=sizeof(Draw)};
    rhi_raster_state_t additive={RHI_DEPTH_OFF,0,RHI_BLEND_ADDITIVE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t rgba8=0,hdr=0,invalid=0;
    rhi_raster_state_t bad=additive;bad.blend_mode=RHI_BLEND_ADDITIVE+1;
    CHECK(rhi_create_raster_pipeline(r,&shader,&bad,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    CHECK(rhi_create_raster_pipeline(r,&shader,&additive,&rgba8)==RHI_OK&&rgba8);
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&additive,RHI_TARGET_FORMAT_RGBA16_FLOAT,&hdr)==RHI_OK&&hdr);
    CHECK(rhi_metal_pipeline_binding_mode(r,rgba8)==(force?0:1));
    CHECK(rhi_metal_pipeline_binding_mode(r,hdr)==(force?0:1));
    const uint8_t white[]={255,255,255,255};
    rhi_texture_desc_t td={1,1,white};rhi_texture_t tex=0;CHECK(rhi_create_texture(r,&td,&tex)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    Draw draw={tex,sampler,{0,0},{0,0,0,0}};
    rhi_target_desc_t target={SIDE,SIDE,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t a=0,b=0;rhi_texture_t unused=0;
    CHECK(rhi_create_target(r,&target,&a,&unused)==RHI_OK);target.color_format=RHI_TARGET_FORMAT_RGBA16_FLOAT;
    CHECK(rhi_create_target(r,&target,&b,&unused)==RHI_OK);
    CHECK(rgba8_oracle(r,a,rgba8,hdr,&draw)==0);
    CHECK(hdr_oracle(r,b,hdr,rgba8,&draw)==0);
    CHECK(rhi_destroy_target(r,a)==RHI_OK&&rhi_destroy_target(r,b)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,rgba8)==RHI_OK&&rhi_destroy_pipeline(r,hdr)==RHI_OK);
    CHECK(rhi_destroy_texture(r,tex)==RHI_OK&&rhi_destroy_sampler(r,sampler)==RHI_OK);
    rhi_shutdown(r);printf("PASS additive %u exact RGBA8 and %u exact RGBA16_FLOAT pixels mode=%s\n",4u*PIXELS,3u*PIXELS,force?"direct":"native argument tables");
    return 0;
}}
