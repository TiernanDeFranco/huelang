#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct {uint32_t texture,sampler,padding[2];float lod,u,v,pad;} Payload;
static int submit(rhi_t*r,rhi_pipeline_t p,rhi_target_t t,Payload payload){
    const float clear[]={0,0,0,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}
static int verify(rhi_t*r,rhi_target_t t,const unsigned char expected[4],unsigned tolerance){
    unsigned char pixels[16*16*4];rhi_target_readback_desc_t rb={pixels,sizeof(pixels),16*4};
    CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    for(unsigned i=0;i<sizeof(pixels);++i){
        if(abs((int)pixels[i]-(int)expected[i%4])>(int)tolerance){
            fprintf(stderr,"pixel %u channel %u got %u expected %u (tolerance %u)\n",i/4,i%4,pixels[i],expected[i%4],tolerance);return 1;
        }
    }
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);BOOL force=argc==8;
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];
    CHECK(direct&&native);
    rhi_device_desc_t d={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();
    BOOL tier2=device.argumentBuffersSupport==MTLArgumentBuffersTier2,bc=device.supportsBCTextureCompression;[device release];
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.bc_compression==bc&&caps.rgba8_srgb==1);
    rhi_metal_shader_t vertex={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=32,
        .bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t fragment=vertex;fragment.entry=argv[3];fragment.bindless_entry=argv[6];
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t p={.vertex={.backend_data=&vertex,.backend_data_size=sizeof(vertex)},.fragment={.backend_data=&fragment,.backend_data_size=sizeof(fragment)},.auto_bind=bindings,.auto_bind_count=2,.push_size=32};
    rhi_pipeline_t pipeline;CHECK(rhi_create_pipeline(r,&p,&pipeline)==RHI_OK);
    CHECK(rhi_metal_pipeline_binding_mode(r,pipeline)==(tier2&&!force));
    // Non-power-of-two, partial blocks and distinct colors in every level.
    const unsigned char rows[3][4]={{128,64,0,192},{0,0,255,128},{0,255,0,255}};
    unsigned char data[72];for(unsigned i=0;i<18;++i)memcpy(data+i*4,rows[i<15?0:i<17?1:2],4);
    rhi_texture_t linear=0,srgb=0,partial=0,single=0,invalid=123,compressed[2]={0};
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof(data),&linear)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_SRGB,3,data,sizeof(data),&srgb)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,2,data,68,&partial)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,1,1,RHI_TEXTURE_RGBA8_UNORM,1,rows[0],4,&single)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,71,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&invalid==0);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,73,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&invalid==0);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,4,data,76,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&invalid==0);
    // BC1 RGB565 primary endpoints. BC3 uses constant 128 alpha and the
    // same color payload; mip dimensions 5x3, 2x1 and 1x1 occupy 4 blocks.
    unsigned char bc1[32]={0},bc3[64]={0};
    const uint16_t colors[]={0xf800,0x001f,0x001f,0x07e0};
    for(unsigned i=0;i<4;++i){bc1[i*8]=colors[i]&255;bc1[i*8+1]=colors[i]>>8;
        bc3[i*16]=bc3[i*16+1]=128;memcpy(bc3+i*16+8,bc1+i*8,8);}
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC1_SRGB,3,bc1,31,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&invalid==0);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC3_SRGB,3,bc3,63,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&invalid==0);
    rhi_result_t expect_bc=bc?RHI_OK:RHI_ERROR_UNSUPPORTED;
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC1_SRGB,3,bc1,sizeof(bc1),&compressed[0])==expect_bc);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC3_SRGB,3,bc3,sizeof(bc3),&compressed[1])==expect_bc);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t nearest,filter;
    CHECK(rhi_create_sampler(r,&sd,&nearest)==RHI_OK);sd.filter=RHI_FILTER_LINEAR;CHECK(rhi_create_sampler(r,&sd,&filter)==RHI_OK);
    rhi_target_desc_t td={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t t;rhi_texture_t unused;
    CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
    Payload payload={.texture=linear,.sampler=nearest,.u=0.5,.v=0.5};
    unsigned cases=0;
#define PROBE(tex,samp,level,expected,tol) do{payload.texture=(tex);payload.sampler=(samp);payload.lod=(level);CHECK(!submit(r,pipeline,t,payload));CHECK(!verify(r,t,(expected),(tol)));++cases;}while(0)
    for(unsigned i=0;i<3;++i)PROBE(linear,nearest,i,rows[i],0);
    const unsigned char decoded[]={55,13,0,192};PROBE(srgb,nearest,0,decoded,1);
    PROBE(srgb,nearest,1,rows[1],0);PROBE(srgb,nearest,2,rows[2],0);
    PROBE(single,nearest,9,rows[0],0);
    PROBE(partial,nearest,9,rows[1],0); // partial chain clamps at its last level
    PROBE(linear,nearest,0.75f,rows[1],0);
    const unsigned char interp[]={64,32,128,160};PROBE(linear,filter,0.5f,interp,1);
    if(bc){const unsigned char c[3][4]={{255,0,0,255},{0,0,255,255},{0,255,0,255}};
        for(unsigned k=0;k<2;++k)for(unsigned i=0;i<3;++i){unsigned char v[4];memcpy(v,c[i],4);if(k)v[3]=128;
            PROBE(compressed[k],nearest,i,v,0);}
        payload.u=0.99f;PROBE(compressed[0],nearest,0,c[1],0);payload.u=0.5f;
    }
    // Retire the resource before collecting its actual submitted pixels,
    // reissue the slot, then show stale handle rejection.
    payload.texture=linear;payload.sampler=nearest;payload.lod=0;
    CHECK(!submit(r,pipeline,t,payload));
    CHECK(rhi_destroy_texture(r,linear)==RHI_OK);
    rhi_texture_t replacement;
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof(data),&replacement)==RHI_OK);
    CHECK(replacement!=linear&&(replacement&RHI_HANDLE_SLOT_MASK)==(linear&RHI_HANDLE_SLOT_MASK)&&!verify(r,t,rows[0],0));++cases;
    const float clear[]={0,0,0,0};CHECK(rhi_begin_frame(r)==RHI_OK);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof(data),&invalid)==RHI_ERROR_INVALID_STATE&&invalid==0);
    CHECK(rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,pipeline)==RHI_OK&&rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    PROBE(replacement,nearest,2,rows[2],0);
    rhi_shutdown(r);printf("PASS texture chain %u pixels (sRGB and mip interpolation tolerance 1) mode=%s BC=%u\n",cases*256,tier2&&!force?"native":"direct",(unsigned)bc);return 0;
}}
