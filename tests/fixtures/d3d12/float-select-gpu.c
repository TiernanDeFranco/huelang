/* Actual generated HDX shader; independent CPU f32 oracle. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
enum {SIDE=16,PIXELS=SIDE*SIDE,MAX_ARTIFACT=16*1024*1024};
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<32||n>MAX_ARTIFACT||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t*data=(uint8_t*)malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
static void log_message(void*user,const char*m){
    unsigned*errors=(unsigned*)user;fprintf(stderr,"%s\n",m);
    if(strstr(m,"validation ERROR")||strstr(m,"validation error")||strstr(m,"Validation Error"))++*errors;
}
int main(int argc,char**argv){
    CHECK(argc==2);
    size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob);
    CHECK(le32(blob)==0x31584448u&&le32(blob+12)==4&&le32(blob+16)==0&&le32(blob+28)==1);
    size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-32&&ps==len-32-vs&&ps>=4);
    CHECK(!memcmp(blob+32,"DXBC",4)&&!memcmp(blob+32+vs,"DXBC",4));
    rhi_pipeline_desc_t shader={0};
    shader.vertex.backend_data=blob+32;shader.vertex.backend_data_size=vs;
    shader.fragment.backend_data=blob+32+vs;shader.fragment.backend_data_size=ps;
    shader.push_size=4;
    unsigned errors=0;rhi_device_desc_t d={0};d.enable_validation=1;d.log=log_message;d.log_user=&errors;d.backend=rhi_d3d12_backend();
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
    rhi_target_desc_t td={SIDE,SIDE,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t t=0;rhi_texture_t unused=0;CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_UNORM,&p)==RHI_OK);
    const float clear[]={0,0,0,0};const float modes[]={0.f,66.f};
    for(unsigned i=0;i<2;++i){
        float mode=modes[i];
        float pulse=0.5f+0.5f*sinf(0.5f+(i?3.14159f:0.f));
        unsigned expect=(unsigned)(pulse*255.f+0.5f);CHECK(expect==(i?66u:189u));
        CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK);
        CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,&mode,sizeof mode)==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
        uint8_t pixels[PIXELS*4];rhi_target_readback_desc_t rb={pixels,sizeof pixels,SIDE*4};CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
        for(unsigned j=0;j<sizeof pixels;++j){unsigned want=j%4==3?255u:expect;
            if(abs((int)pixels[j]-(int)want)>1){fprintf(stderr,"mode=%f pixel %u got %u expected %u\n",mode,j/4,pixels[j],want);return 1;}}
    }
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK);
    rhi_shutdown(r);free(blob);CHECK(!errors);
    puts("PASS D3D12 f32 select 2 cases, 512 pixels, tolerance<=1, validation=0");return 0;
}
