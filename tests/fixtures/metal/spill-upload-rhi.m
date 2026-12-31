#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"spill RHI line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct {uint32_t handles[4];float ink[4];uint32_t selection,padding[3];} Payload;
static int render(rhi_t*r,rhi_target_t target,rhi_pipeline_t p,Payload payload){
    const float clear[]={0,0,0,1};
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK);return 0;
}
static int pixels(rhi_t*r,rhi_target_t t,const unsigned char expected[4]){
    unsigned char bytes[64*64*4];rhi_target_readback_desc_t rd={bytes,sizeof(bytes),64*4};
    CHECK(rhi_target_readback(r,t,&rd)==RHI_OK);
    for(unsigned i=0;i<sizeof(bytes);++i)CHECK(bytes[i]==expected[i%4]);
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);BOOL force=argc==8;
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];CHECK(direct&&native);
    rhi_device_desc_t d={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();BOOL tier2=device.argumentBuffersSupport==MTLArgumentBuffersTier2;[device release];
    rhi_metal_shader_t vs={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=48,
        .bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    vs.min_bytes[0]=16;vs.min_bytes[1]=16;vs.sizes_count=2;vs.sizes_slots[0]=0;vs.sizes_slots[1]=1;
    rhi_metal_shader_t fs=vs;fs.entry=argv[3];fs.bindless_entry=argv[6];
    rhi_auto_bind_t binds[]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_TEXTURE},{12,3,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t pd={.vertex={.backend_data=&vs,.backend_data_size=sizeof(vs)},.fragment={.backend_data=&fs,.backend_data_size=sizeof(fs)},.auto_bind=binds,.auto_bind_count=4,.push_size=48};
    rhi_pipeline_t p;CHECK(rhi_create_pipeline(r,&pd,&p)==RHI_OK);
    CHECK(rhi_metal_pipeline_binding_mode(r,p)==(tier2&&!force));
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.upload_capacity==1024*1024);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler;
    CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    const unsigned char white[]={255,255,255,255};rhi_texture_desc_t td={1,1,white};rhi_texture_t texture;
    CHECK(rhi_create_texture(r,&td,&texture)==RHI_OK);
    const float triangle[]={-1,-1,0,1,3,-1,0,1,-1,3,0,1};
    const float tints[3][4]={{1,0,0,1},{0,1,0,1},{0,0,1,1}};
    const float later[3][4]={{0,1,1,1},{1,0,1,1},{1,1,0,1}};
    const unsigned char expected[3][2][4]={{{255,0,0,255},{0,255,255,255}},
        {{0,255,0,255},{255,0,255,255}},{{0,0,255,255},{255,255,0,255}}};
    rhi_target_desc_t target={64,64,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t targets[3][2];rhi_texture_t unused;
    for(unsigned i=0;i<3;++i)for(unsigned j=0;j<2;++j)CHECK(rhi_create_target(r,&target,&targets[i][j],&unused)==RHI_OK);
    const size_t primary=1024*1024,large=primary+16;
    unsigned char*data=calloc(1,large);CHECK(data);
    rhi_buffer_t stale=0;
    for(unsigned i=0;i<3;++i){
        CHECK(rhi_begin_frame(r)==RHI_OK);
        rhi_buffer_t invalid=123;
        // An impossible size is refused before reading the input pointer.
        CHECK(rhi_upload_buffer(r,data,16*1024*1024+1,&invalid)==RHI_ERROR_LIMIT&&invalid==0);
        rhi_buffer_t full,positions,tint,late;
        CHECK(rhi_upload_buffer(r,data,primary,&full)==RHI_OK);
        CHECK(rhi_upload_buffer(r,triangle,sizeof(triangle),&positions)==RHI_OK);
        memcpy(data+large-16,tints[i],16);
        CHECK(rhi_upload_buffer(r,data,large,&tint)==RHI_OK);
        Payload payload={{positions,tint,texture,sampler},{1,1,1,1},(uint32_t)(large/16-1),{0,0,0}};
        // Actual draw references the final element of a >1MiB upload.
        // The native descriptor table itself cannot fit in the primary page.
        CHECK(!render(r,targets[i][0],p,payload));
        CHECK(rhi_update_buffer(r,tint,0,tints[i],16)==RHI_ERROR_INVALID_STATE);
        if(stale)CHECK(rhi_update_buffer(r,stale,0,tints[i],16)==RHI_ERROR_INVALID_HANDLE);
        // A second transient resource arrives after the argument heap was
        // already used. Its fresh slot must not change the earlier draw.
        CHECK(rhi_upload_buffer(r,later[i],16,&late)==RHI_OK);
        payload.handles[1]=late;payload.selection=0;
        CHECK(!render(r,targets[i][1],p,payload));
        CHECK(rhi_end_frame(r)==RHI_OK);
        stale=tint;
    }
    free(data);
    for(unsigned i=0;i<3;++i)for(unsigned j=0;j<2;++j)CHECK(!pixels(r,targets[i][j],expected[i][j]));
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_update_buffer(r,stale,0,later[0],16)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_end_frame(r)==RHI_OK);
    rhi_shutdown(r);printf("PASS Metal spill upload 24576 exact RGBA pixels mode=%s new handles after heap use, >1MiB data and stale/limit refusal\n",tier2&&!force?"native":"direct");return 0;
}}
