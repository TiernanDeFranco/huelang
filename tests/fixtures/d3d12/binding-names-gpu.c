/* Actual generated HDX shader, independently checked descriptor binding values. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<32||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t*data=malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
static void log_message(void*user,const char*m){unsigned*errors=user;fprintf(stderr,"%s\n",m);if(strstr(m,"validation ERROR")||strstr(m,"validation error"))++*errors;}
int main(int argc,char**argv){
    CHECK(argc==2);size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob);
    CHECK(le32(blob)==0x31584448u&&le32(blob+12)==16&&le32(blob+16)==4&&le32(blob+28)==1);
    const uint8_t kinds[]={RHI_RESOURCE_TEXTURE,RHI_RESOURCE_SAMPLER,RHI_RESOURCE_BUFFER,RHI_RESOURCE_TEXTURE};
    rhi_auto_bind_t bindings[4];size_t header=32+4*12;
    CHECK(len>=header);for(unsigned i=0;i<4;++i){const uint8_t*row=blob+32+12*i;CHECK(le32(row)==i*4&&le32(row+4)==i&&le32(row+8)==kinds[i]);bindings[i]=(rhi_auto_bind_t){i*4,(uint8_t)i,kinds[i]};}
    size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-header&&ps==len-header-vs&&ps>=4);
    CHECK(!memcmp(blob+header,"DXBC",4)&&!memcmp(blob+header+vs,"DXBC",4));
    rhi_pipeline_desc_t shader={0};shader.vertex.backend_data=blob+header;shader.vertex.backend_data_size=vs;shader.fragment.backend_data=blob+header+vs;shader.fragment.backend_data_size=ps;shader.push_size=16;shader.auto_bind=bindings;shader.auto_bind_count=4;
    unsigned errors=0;rhi_device_desc_t d={0};d.backend=rhi_d3d12_backend();d.enable_validation=1;d.log=log_message;d.log_user=&errors;
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
    const uint8_t a[]={32,64,16,32},b[]={16,32,64,32};const float data[]={0.125f,0.125f,0.125f,0.125f};
    rhi_texture_t ta=0,tb=0;CHECK(rhi_create_texture_chain(r,1,1,RHI_TEXTURE_RGBA8_UNORM,1,a,sizeof a,&ta)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,1,1,RHI_TEXTURE_RGBA8_UNORM,1,b,sizeof b,&tb)==RHI_OK&&ta!=tb);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    rhi_buffer_desc_t bd={sizeof data,data};rhi_buffer_t buffer=0;CHECK(rhi_create_buffer(r,&bd,&buffer)==RHI_OK);
    rhi_target_desc_t td={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t t=0;rhi_texture_t unused=0;CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_UNORM,&p)==RHI_OK);
    const float clear[]={0,0,0,0};uint32_t words[]={ta,sampler,buffer,tb};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,words,sizeof words)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    uint8_t pixels[16*16*4];rhi_target_readback_desc_t rb={pixels,sizeof pixels,16*4};CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    const unsigned expected[]={80,128,112,96};for(unsigned i=0;i<sizeof pixels;++i)CHECK(abs((int)pixels[i]-(int)expected[i%4])<=1);
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK&&rhi_destroy_buffer(r,buffer)==RHI_OK&&rhi_destroy_sampler(r,sampler)==RHI_OK&&rhi_destroy_texture(r,ta)==RHI_OK&&rhi_destroy_texture(r,tb)==RHI_OK);
    rhi_shutdown(r);free(blob);CHECK(!errors);puts("PASS D3D12 numeric/colliding resource names: 256 exact RGBA8 pixels, 4 distinct reflected slots, validation=0");return 0;
}
