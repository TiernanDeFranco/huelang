/* Actual native typed storage alias proof. The u32 payload never passes
 * through a float load. Only individual output bytes become UNORM colors. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
enum {N=8};
typedef struct {uint32_t tag,pad[3];float value[3];uint32_t tail;} Rec;
_Static_assert(sizeof(Rec)==32,"shader Rec storage stride");
static uint32_t*load(const char*name,size_t*n){
    FILE*f=fopen(name,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);
    if(l<20||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}
    fclose(f);*n=(size_t)l;return p;
}
static void log_message(void*u,const char*m){
    unsigned*errors=u;if(strstr(m,"validation ERROR")||strstr(m,"Validation Error"))++*errors;fprintf(stderr,"%s\n",m);
}
static int exercise(const uint32_t*g,size_t gn,unsigned force){
    unsigned errors=0;
#ifdef HUE_MIXED_D3D12
    rhi_device_desc_t d={.backend=rhi_d3d12_backend(),.enable_validation=1,.log=log_message,.log_user=&errors};
#else
    rhi_device_desc_t d={.backend=rhi_vulkan_backend(),.force_bindful_fallback=force,.enable_validation=1,.log=log_message,.log_user=&errors};
#endif
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&rhi_is_bindless(r)==!force);
    const uint32_t values[N]={1,0x00003fffu,0x80000000u,0x7fc00000u,0xffffffffu,0x7f800000u,0xdeadbeefu,0};
    float positions[N];uint32_t alias_bits[N];Rec records[N]={0};
    for(unsigned i=0;i<N;++i){
        positions[i]=(float)i;memcpy(&alias_bits[i],&positions[i],4);
        records[i].tag=alias_bits[i];records[i].value[0]=(float)i*.125f;records[i].value[1]=-.5f;records[i].value[2]=.25f;
    }
    const uint32_t indices[]={0,1,2,2,1,3};rhi_buffer_t pos=0,bits=0,record=0,separate=0,index=0;
    rhi_buffer_desc_t b={sizeof positions,positions};CHECK(rhi_create_buffer(r,&b,&pos)==RHI_OK);
    b.data=values;b.size=sizeof values;CHECK(rhi_create_buffer(r,&b,&bits)==RHI_OK);
    b.data=records;b.size=sizeof records;CHECK(rhi_create_buffer(r,&b,&record)==RHI_OK);
    b.data=alias_bits;b.size=sizeof alias_bits;CHECK(rhi_create_buffer(r,&b,&separate)==RHI_OK);
    b.data=indices;b.size=sizeof indices;CHECK(rhi_create_buffer(r,&b,&index)==RHI_OK);
    const uint8_t white[]={255,255,255,255};rhi_texture_t tex=0;
    rhi_texture_desc_t td={1,1,white};CHECK(rhi_create_texture(r,&td,&tex)==RHI_OK);
    rhi_sampler_t sampler=0;rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    rhi_auto_bind_t bind[6]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_TEXTURE},{8,2,RHI_RESOURCE_BUFFER},{12,3,RHI_RESOURCE_SAMPLER},{16,4,RHI_RESOURCE_BUFFER},{20,5,RHI_RESOURCE_BUFFER}};
    rhi_pipeline_desc_t shader={0};shader.push_size=24;shader.auto_bind=bind;shader.auto_bind_count=6;
#ifdef HUE_MIXED_D3D12
    CHECK(g[0]==0x31584448u&&g[3]==24&&g[4]==6);
    size_t header=32u+6u*12u,vs=g[5],ps=g[6];CHECK(gn>=header&&vs>=4&&vs<=gn-header&&ps>=4&&ps==gn-header-vs);
    for(unsigned i=0;i<6;++i)CHECK(g[8+3*i]==bind[i].push_offset&&g[9+3*i]==bind[i].slot&&g[10+3*i]==bind[i].resource_type);
    shader.vertex.backend_data=(const uint8_t*)g+header;shader.vertex.backend_data_size=vs;
    shader.fragment.backend_data=(const uint8_t*)g+header+vs;shader.fragment.backend_data_size=ps;
#else
    CHECK(g[0]==0x31505348u&&g[3]==24&&g[4]==6);
    for(unsigned i=0;i<6;++i)CHECK(g[12+3*i]==bind[i].push_offset&&g[13+3*i]==bind[i].slot&&g[14+3*i]==bind[i].resource_type);
    size_t cursor=12+18,sizes[4];const uint32_t*stages[4];
    for(unsigned i=0;i<4;++i){size_t n=g[6+i];CHECK(cursor<=gn/4&&n>=5&&n<=gn/4-cursor);stages[i]=g+cursor;sizes[i]=n*4;cursor+=n;}CHECK(cursor==gn/4);
    shader.vertex.bindless_spirv=stages[0];shader.vertex.bindless_size=sizes[0];shader.fragment.bindless_spirv=stages[1];shader.fragment.bindless_size=sizes[1];
    shader.vertex.fallback_spirv=stages[2];shader.vertex.fallback_size=sizes[2];shader.fragment.fallback_spirv=stages[3];shader.fragment.fallback_size=sizes[3];
#endif
    rhi_target_desc_t target_desc={N,1,0,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t target=0;rhi_texture_t target_tex=0;
    CHECK(rhi_create_target(r,&target_desc,&target,&target_tex)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t pipeline=0;
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&pipeline)==RHI_OK);
    const float clear[]={1,0,1,1};uint8_t pixels[N*4];rhi_target_readback_desc_t rb={pixels,sizeof pixels,N*4};
    for(unsigned f=0;f<4;++f){
        // Same f32 buffer also read through a distinct logical u32 descriptor.
        // Alternate with a distinct buffer containing the identical raw bits.
        uint32_t push[]={pos,tex,bits,sampler,record,(f&1u)?separate:pos};
        CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,pipeline)==RHI_OK);
        CHECK(rhi_push_constants(r,push,sizeof push)==RHI_OK&&rhi_draw_indexed(r,index,6,0,0,N,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK&&rhi_target_readback(r,target,&rb)==RHI_OK);
        for(unsigned i=0;i<N;++i)for(unsigned k=0;k<4;++k)CHECK(pixels[i*4+k]==(uint8_t)(values[i]>>(k*8)));
        printf("frame=%u force=%u same_handle=%u exact raw integer bits with f32/u32/record typed views\n",f,force,!(f&1u));
    }
    CHECK(rhi_destroy_pipeline(r,pipeline)==RHI_OK&&rhi_destroy_target(r,target)==RHI_OK);
    CHECK(rhi_destroy_buffer(r,pos)==RHI_OK&&rhi_destroy_buffer(r,bits)==RHI_OK&&rhi_destroy_buffer(r,record)==RHI_OK&&rhi_destroy_buffer(r,separate)==RHI_OK&&rhi_destroy_buffer(r,index)==RHI_OK);
    CHECK(rhi_destroy_texture(r,tex)==RHI_OK&&rhi_destroy_sampler(r,sampler)==RHI_OK);
    rhi_shutdown(r);CHECK(!errors);return 0;
}
int main(int argc,char**argv){
    CHECK(argc==2);size_t n=0;uint32_t*g=load(argv[1],&n);CHECK(g);
    CHECK(!exercise(g,n,0));
#ifndef HUE_MIXED_D3D12
    CHECK(!exercise(g,n,1));
#endif
    free(g);puts("PASS mixed typed draw storage exact native pixels");return 0;
}
