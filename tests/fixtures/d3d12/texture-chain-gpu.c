#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr,"line %d: %s\n",__LINE__,#x); return 1; } } while (0)
enum {SIDE=16,PIXELS=SIDE*SIDE,MAX_ARTIFACT=16*1024*1024};
typedef struct {uint32_t texture,sampler,padding[2];float lod,u,v,pad;} Draw;
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<32||n>MAX_ARTIFACT||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t *data=(uint8_t*)malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
static void log_message(void*user,const char*message){
    unsigned*errors=(unsigned*)user;fprintf(stderr,"%s\n",message);
    if(strstr(message,"D3D12 validation ERROR"))++*errors;
}
static int submit(rhi_t*r,rhi_pipeline_t p,rhi_target_t t,const Draw*draw){
    const float clear[]={0,0,0,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,draw,sizeof(*draw))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}
static int verify(rhi_t*r,rhi_target_t t,const uint8_t expected[4],unsigned tolerance){
    // Guard padding around every row: readback must not write beyond pixel rows.
    enum{PITCH=SIDE*4+12};uint8_t pixels[SIDE*PITCH];memset(pixels,0x6b,sizeof pixels);
    rhi_target_readback_desc_t rb={pixels,sizeof pixels,PITCH};CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    for(unsigned y=0;y<SIDE;++y){
        for(unsigned x=0;x<SIDE*4;++x){
            const unsigned got=pixels[y*PITCH+x];
            if(abs((int)got-(int)expected[x%4])>(int)tolerance){
                fprintf(stderr,"pixel %u,%u channel %u got %u expected %u (tol %u)\n",x/4,y,x%4,got,expected[x%4],tolerance);return 1;}
        }
        for(unsigned x=SIDE*4;x<PITCH;++x)CHECK(pixels[y*PITCH+x]==0x6b);
    }
    return 0;
}
int main(int argc,char**argv){
    CHECK(argc==2);size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob);
    CHECK(le32(blob)==0x31584448u&&le32(blob+12)==sizeof(Draw)&&le32(blob+16)==2&&le32(blob+28)==1);
    const size_t head=32+2*12;CHECK(len>=head);
    const size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-head&&ps==len-head-vs&&ps>=4);
    CHECK(!memcmp(blob+head,"DXBC",4)&&!memcmp(blob+head+vs,"DXBC",4));
    rhi_auto_bind_t bindings[2]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    for(unsigned i=0;i<2;++i){const uint8_t*b=blob+32+12*i;CHECK(le32(b)==bindings[i].push_offset&&le32(b+4)==bindings[i].slot&&le32(b+8)==bindings[i].resource_type);}
    rhi_pipeline_desc_t shader={0};shader.vertex.backend_data=blob+head;shader.vertex.backend_data_size=vs;
    shader.fragment.backend_data=blob+head+vs;shader.fragment.backend_data_size=ps;
    shader.auto_bind=bindings;shader.auto_bind_count=2;shader.push_size=sizeof(Draw);
    unsigned errors=0;rhi_device_desc_t d={0};d.backend=rhi_d3d12_backend();d.enable_validation=1;d.log=log_message;d.log_user=&errors;
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);CHECK(rhi_is_bindless(r)==1);
    rhi_capabilities_t caps={0};CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.rgba8_srgb==1&&!caps.bc_compression);
    rhi_target_desc_t td={SIDE,SIDE,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t t=0;rhi_texture_t unused=0;
    CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_UNORM,&p)==RHI_OK);
    // Tight 5x3 (60 bytes), 2x1 (8), 1x1 (4), unrelated row and level alignments.
    const uint8_t colors[3][4]={{128,64,0,192},{0,0,255,128},{0,255,0,255}};
    uint8_t data[72];for(unsigned i=0;i<18;++i)memcpy(data+i*4,colors[i<15?0:i<17?1:2],4);
    rhi_texture_t linear=0,srgb=0,partial=0,single=0,legacy=0,gradient=0,invalid=123;
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof data,&linear)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_SRGB,3,data,sizeof data,&srgb)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,2,data,68,&partial)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,1,1,RHI_TEXTURE_RGBA8_UNORM,1,colors[0],4,&single)==RHI_OK);
    rhi_texture_desc_t old={1,1,colors[0]};CHECK(rhi_create_texture(r,&old,&legacy)==RHI_OK);
    uint8_t grad[72];for(unsigned i=0;i<18;++i){grad[i*4]=(uint8_t)(i*13);grad[i*4+1]=(uint8_t)(255-i*7);grad[i*4+2]=(uint8_t)(i*3);grad[i*4+3]=(uint8_t)(90+i*5);}
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,grad,sizeof grad,&gradient)==RHI_OK);
    CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,71,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,73,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,4,data,76,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,0,RHI_TEXTURE_RGBA8_UNORM,1,data,0,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,0,data,0,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM+1,1,data,60,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    uint8_t compressed[64]={0};invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC1_SRGB,3,compressed,32,&invalid)==RHI_ERROR_UNSUPPORTED&&!invalid);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_BC3_SRGB,3,compressed,64,&invalid)==RHI_ERROR_UNSUPPORTED&&!invalid);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t nearest=0,filter=0;
    CHECK(rhi_create_sampler(r,&sd,&nearest)==RHI_OK);sd.filter=RHI_FILTER_LINEAR;CHECK(rhi_create_sampler(r,&sd,&filter)==RHI_OK);
    Draw draw={linear,nearest,{0,0},0,0.5f,0.5f,0};unsigned cases=0;
#define PROBE(tex,samp,level,expected,tol) do {draw.texture=(tex);draw.sampler=(samp);draw.lod=(float)(level);CHECK(!submit(r,p,t,&draw));CHECK(!verify(r,t,(expected),(tol)));++cases;} while(0)
    for(unsigned i=0;i<3;++i)PROBE(linear,nearest,i,colors[i],0);
    const uint8_t decoded[]={55,13,0,192};PROBE(srgb,nearest,0,decoded,1);
    PROBE(srgb,nearest,1,colors[1],0);PROBE(srgb,nearest,2,colors[2],0);
    PROBE(single,nearest,9,colors[0],0);PROBE(legacy,nearest,9,decoded,1);
    PROBE(partial,nearest,9,colors[1],0);PROBE(linear,nearest,0.75f,colors[1],0);
    const uint8_t interp[]={64,32,128,160},srgb_interp[]={28,7,128,160};
    PROBE(linear,filter,0.5f,interp,1);PROBE(srgb,filter,0.5f,srgb_interp,1);
    // Spatially distinct samples expose wrongly padded rows and level offsets.
    draw.u=0.1f;draw.v=1.f/6.f;PROBE(gradient,nearest,0,grad,0);
    draw.u=0.9f;draw.v=5.f/6.f;PROBE(gradient,nearest,0,grad+14*4,0);
    draw.u=0.25f;draw.v=0.5f;PROBE(gradient,nearest,1,grad+15*4,0);
    draw.u=0.75f;PROBE(gradient,nearest,1,grad+16*4,0);
    draw.u=0.5f;PROBE(gradient,nearest,2,grad+17*4,0);
    // Retire a sampled texture while previous submission can still be live;
    // a new chain cannot republish its old handle or mutate those pixels.
    draw.texture=linear;draw.sampler=nearest;draw.lod=0;CHECK(!submit(r,p,t,&draw));
    CHECK(rhi_destroy_texture(r,linear)==RHI_OK);CHECK(rhi_destroy_texture(r,linear)==RHI_ERROR_INVALID_HANDLE);
    rhi_texture_t replacement=0;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof data,&replacement)==RHI_OK);
    CHECK(replacement!=linear&&!verify(r,t,colors[0],0));++cases;
    const float clear[]={0,0,0,0};CHECK(rhi_begin_frame(r)==RHI_OK);
    invalid=123;CHECK(rhi_create_texture_chain(r,5,3,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof data,&invalid)==RHI_ERROR_INVALID_STATE&&!invalid);
    CHECK(rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,&draw,sizeof draw)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    PROBE(replacement,nearest,2,colors[2],0);
    CHECK(rhi_destroy_texture(r,replacement)==RHI_OK&&rhi_destroy_texture(r,srgb)==RHI_OK&&rhi_destroy_texture(r,partial)==RHI_OK);
    CHECK(rhi_destroy_texture(r,single)==RHI_OK&&rhi_destroy_texture(r,legacy)==RHI_OK&&rhi_destroy_texture(r,gradient)==RHI_OK);
    CHECK(rhi_destroy_sampler(r,nearest)==RHI_OK&&rhi_destroy_sampler(r,filter)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK);rhi_shutdown(r);free(blob);CHECK(errors==0);
    printf("PASS D3D12 RGBA8 mip chains %u cases, %u pixels, sRGB/mip tolerance<=1, validation=0\n",cases,cases*PIXELS);
    return 0;
}
