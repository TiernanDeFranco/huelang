/* Opt-in HSP/HDX reflexive bake test. No dormant handles are created. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<48||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t*data=malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
static unsigned srgb(float linear){float v=linear<=0.0031308f?12.92f*linear:1.055f*powf(linear,1.f/2.4f)-0.055f;return (unsigned)(v*255.f+0.5f);}
int main(int argc,char**argv){
    CHECK(argc==2||argc==3);size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob&&le32(blob+12)==4&&le32(blob+16)==1);
    rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};rhi_pipeline_desc_t shader={0};shader.push_size=4;shader.auto_bind=&binding;shader.auto_bind_count=1;
    rhi_device_desc_t d={0};d.enable_validation=1;
#ifdef HUE_TEST_VULKAN
    CHECK(len>=60&&le32(blob)==0x31505348u&&!le32(blob+20)&&!le32(blob+40)&&!le32(blob+44));
    const size_t head=60;CHECK(!le32(blob+48)&&!le32(blob+52)&&!le32(blob+56));
    const uint32_t*stage[4];size_t sizes[4],cursor=head;
    for(unsigned i=0;i<4;++i){size_t words=le32(blob+24+4*i);CHECK(words>=5&&words<=(len-cursor)/4);sizes[i]=words*4;stage[i]=(const uint32_t*)(blob+cursor);CHECK(le32(blob+cursor)==0x07230203u);cursor+=sizes[i];}
    CHECK(cursor==len);shader.vertex.bindless_spirv=stage[0];shader.vertex.bindless_size=sizes[0];shader.fragment.bindless_spirv=stage[1];shader.fragment.bindless_size=sizes[1];shader.vertex.fallback_spirv=stage[2];shader.vertex.fallback_size=sizes[2];shader.fragment.fallback_spirv=stage[3];shader.fragment.fallback_size=sizes[3];
    d.backend=rhi_vulkan_backend();d.force_bindful_fallback=(uint32_t)(argc==3);
#else
    const size_t head=44;CHECK(le32(blob)==0x31584448u&&le32(blob+28)==1&&!le32(blob+32)&&!le32(blob+36)&&!le32(blob+40));
    size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-head&&ps==len-head-vs&&ps>=4);
    shader.vertex.backend_data=blob+head;shader.vertex.backend_data_size=vs;shader.fragment.backend_data=blob+head+vs;shader.fragment.backend_data_size=ps;
    d.backend=rhi_d3d12_backend();
#endif
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
    enum{WIDTH=7,HEIGHT=5,PITCH=32};
    float data[68]={WIDTH,HEIGHT,1.f/WIDTH,1.f/HEIGHT};
    data[4]=0.25f;data[4+15*4+2]=0.75f;
    rhi_buffer_desc_t bd={sizeof data,data};rhi_buffer_t buffer=0;CHECK(sizeof data==272&&rhi_create_buffer(r,&bd,&buffer)==RHI_OK);
    rhi_target_desc_t td={WIDTH,HEIGHT,0,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t t=0;rhi_texture_t tex=0;CHECK(rhi_create_target(r,&td,&t,&tex)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&p)==RHI_OK);
    const float clear[]={0,0,0,0};CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,&buffer,sizeof buffer)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    uint8_t pixels[HEIGHT*PITCH];memset(pixels,165,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,PITCH};CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    for(unsigned y=0;y<HEIGHT;++y){for(unsigned x=0;x<WIDTH;++x){
        const unsigned expected[]={srgb(0.25f),srgb(0.75f),srgb((x+0.5f)/WIDTH),(unsigned)((y+0.5f)/HEIGHT*255.f+0.5f)};
        for(unsigned c=0;c<4;++c)CHECK(abs((int)pixels[y*PITCH+x*4+c]-(int)expected[c])<=1);
    }for(unsigned x=WIDTH*4;x<PITCH;++x)CHECK(pixels[y*PITCH+x]==165);}
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK&&rhi_destroy_buffer(r,buffer)==RHI_OK);
    printf("PASS selected bake: 35 oriented sRGB/linear-alpha pixels, real 272-byte data, one bound buffer, %s\n",rhi_is_bindless(r)?"bindless":"fallback");
    rhi_shutdown(r);free(blob);return 0;
}
