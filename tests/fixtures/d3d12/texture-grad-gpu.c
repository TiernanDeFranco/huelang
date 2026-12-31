/* Same explicit gradient oracle for actual HDX and HSP shader artifacts. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#ifdef HUE_TEST_VULKAN
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <math.h>
#endif
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
enum {SIDE=16,PIXELS=SIDE*SIDE,MAX_ARTIFACT=16*1024*1024};
typedef struct{uint32_t texture,sampler,padding[2];float dx,u,v,dy;} Draw;
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<48||n>MAX_ARTIFACT||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t*data=(uint8_t*)malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
static unsigned validation_unavailable;
static void log_message(void*user,const char*m){
    unsigned*errors=(unsigned*)user;fprintf(stderr,"%s\n",m);
    if(strstr(m,"validation ERROR")||strstr(m,"validation error")||strstr(m,"Validation Error"))++*errors;
    if(strstr(m,"VK_LAYER_KHRONOS_validation unavailable"))validation_unavailable=1;
}
static int setup(const uint8_t*blob,size_t len,rhi_pipeline_desc_t*p,rhi_auto_bind_t bindings[2]){
    CHECK(le32(blob+12)==sizeof(Draw)&&le32(blob+16)==2);
#ifdef HUE_TEST_VULKAN
    CHECK(le32(blob)==0x31505348u&&!le32(blob+20)&&!le32(blob+40)&&!le32(blob+44));
    const size_t header=48,head=header+2*12;CHECK(len>=head);
    size_t cursor=head;const uint32_t*stage[4];size_t sizes[4];
    for(unsigned i=0;i<4;++i){size_t words=le32(blob+24+4*i);CHECK(words>=5&&words<=(len-cursor)/4);
        sizes[i]=words*4;stage[i]=(const uint32_t*)(blob+cursor);CHECK(le32(blob+cursor)==0x07230203u);cursor+=sizes[i];}
    CHECK(cursor==len);
    p->vertex.bindless_spirv=stage[0];p->vertex.bindless_size=sizes[0];p->vertex.fallback_spirv=stage[2];p->vertex.fallback_size=sizes[2];
    p->fragment.bindless_spirv=stage[1];p->fragment.bindless_size=sizes[1];p->fragment.fallback_spirv=stage[3];p->fragment.fallback_size=sizes[3];
#else
    CHECK(le32(blob)==0x31584448u&&le32(blob+28)==1);
    const size_t header=32,head=header+2*12;CHECK(len>=head);
    size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-head&&ps==len-head-vs&&ps>=4);
    CHECK(!memcmp(blob+head,"DXBC",4)&&!memcmp(blob+head+vs,"DXBC",4));
    p->vertex.backend_data=blob+head;p->vertex.backend_data_size=vs;p->fragment.backend_data=blob+head+vs;p->fragment.backend_data_size=ps;
#endif
    bindings[0]=(rhi_auto_bind_t){0,0,RHI_RESOURCE_TEXTURE};bindings[1]=(rhi_auto_bind_t){4,1,RHI_RESOURCE_SAMPLER};
    for(unsigned i=0;i<2;++i){const uint8_t*b=blob+header+12*i;CHECK(le32(b)==bindings[i].push_offset&&le32(b+4)==bindings[i].slot&&le32(b+8)==bindings[i].resource_type);}
    p->auto_bind=bindings;p->auto_bind_count=2;p->push_size=sizeof(Draw);return 0;
}
static int probe(rhi_t*r,rhi_pipeline_t p,rhi_target_t t,const Draw*draw,const uint8_t expected[4],unsigned tolerance){
    const float clear[]={0,0,0,0};CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,draw,sizeof(*draw))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    uint8_t pixels[PIXELS*4];rhi_target_readback_desc_t rb={pixels,sizeof pixels,SIDE*4};CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    for(unsigned i=0;i<sizeof pixels;++i){
        unsigned want=expected[i%4];
#ifdef HUE_TEST_VULKAN
        // Vulkan target format follows its actual SRGB surface. Convert
        // linear expected RGB to encoded framebuffer bytes; alpha is linear.
        if(i%4!=3){float linear=(float)want/255.f;float srgb=linear<=0.0031308f?12.92f*linear:1.055f*powf(linear,1.f/2.4f)-0.055f;want=(unsigned)(srgb*255.f+0.5f);}
        if(tolerance<1)tolerance=1;
#endif
        if(abs((int)pixels[i]-(int)want)>(int)tolerance){
        fprintf(stderr,"gradient %f/%f uv=%f/%f pixel %u channel %u got %u expected %u\n",draw->dx,draw->dy,draw->u,draw->v,i/4,i%4,pixels[i],want);return 1;}}
    return 0;
}
int main(int argc,char**argv){
#ifdef HUE_TEST_VULKAN
    CHECK(argc==2||argc==3);
#else
    CHECK(argc==2);
#endif
    size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob);
    rhi_pipeline_desc_t shader={0};rhi_auto_bind_t bindings[2];CHECK(!setup(blob,len,&shader,bindings));
    unsigned errors=0;rhi_device_desc_t d={0};d.enable_validation=1;d.log=log_message;d.log_user=&errors;
#ifdef HUE_TEST_VULKAN
    // The Vulkan provider requires a Win32 surface even for offscreen
    // targets. The test window is never shown or activated.
    HWND window=CreateWindowExW(0,L"STATIC",L"Hue texture oracle",WS_OVERLAPPEDWINDOW,
        0,0,128,128,NULL,NULL,GetModuleHandleW(NULL),NULL);
    CHECK(window);d.surface.win32_hwnd=window;
    d.backend=rhi_vulkan_backend();d.force_bindful_fallback=(uint32_t)(argc==3);
#else
    d.backend=rhi_d3d12_backend();
#endif
    rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
#ifdef HUE_TEST_VULKAN
    CHECK(rhi_is_bindless(r)==(uint32_t)(argc==2));printf("Vulkan binding mode=%s\n",argc==2?"bindless":"fallback");
#else
    CHECK(rhi_is_bindless(r)==1);
#endif
#ifdef HUE_TEST_VULKAN
    const uint32_t target_format=RHI_TARGET_FORMAT_RGBA8_SRGB;
#else
    const uint32_t target_format=RHI_TARGET_FORMAT_RGBA8_UNORM;
#endif
    rhi_target_desc_t td={SIDE,SIDE,0,target_format};rhi_target_t t=0;rhi_texture_t unused=0;CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,target_format,&p)==RHI_OK);
    // 8x8 complete chain. Base has distinct left/right texels, each smaller
    // level has one known color. rho=8*gradient, lod=log2(rho).
    const uint8_t left[4]={64,128,0,192},right[4]={192,64,32,160};
    const uint8_t colors[3][4]={{255,0,0,192},{0,0,255,128},{0,255,0,255}};
    uint8_t bytes[340];
    for(unsigned i=0;i<64;++i)memcpy(bytes+4*i,i%8<4?left:right,4);
    for(unsigned i=64;i<85;++i)memcpy(bytes+4*i,colors[i<80?0:i<84?1:2],4);
    rhi_texture_t tex=0;CHECK(rhi_create_texture_chain(r,8,8,RHI_TEXTURE_RGBA8_UNORM,4,bytes,sizeof bytes,&tex)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t nearest=0,clamp=0,repeat=0;
    CHECK(rhi_create_sampler(r,&sd,&nearest)==RHI_OK);sd.filter=RHI_FILTER_LINEAR;
    CHECK(rhi_create_sampler(r,&sd,&clamp)==RHI_OK);sd.address=RHI_ADDRESS_REPEAT;CHECK(rhi_create_sampler(r,&sd,&repeat)==RHI_OK);
    Draw draw={tex,nearest,{0,0},0.125f,0.0625f,0.0625f,0.125f};unsigned cases=0;
#define GRAD(samp,grad,expected,tol) do{draw.sampler=(samp);draw.dx=(grad);draw.dy=(grad);CHECK(!probe(r,p,t,&draw,(expected),(tol)));++cases;}while(0)
    GRAD(nearest,0.125f,left,0);GRAD(nearest,0.25f,colors[0],0);GRAD(nearest,0.5f,colors[1],0);GRAD(nearest,1.f,colors[2],0);
    const uint8_t interp[]={128,0,128,160};GRAD(clamp,0.35355339f,interp,1);
    // Exact LOD0, texel centers outside [0,1]. Linear repeat wraps while
    // clamp returns edge, independently of mip interpolation.
    draw.u=1.0625f;GRAD(clamp,0.125f,right,0);GRAD(repeat,0.125f,left,0);
    draw.u=-0.0625f;GRAD(clamp,0.125f,left,0);GRAD(repeat,0.125f,right,0);
    CHECK(rhi_destroy_texture(r,tex)==RHI_OK&&rhi_destroy_sampler(r,nearest)==RHI_OK&&rhi_destroy_sampler(r,clamp)==RHI_OK&&rhi_destroy_sampler(r,repeat)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK);
    rhi_shutdown(r);free(blob);CHECK(!errors);
#ifdef HUE_TEST_VULKAN
    DestroyWindow(window);
#endif
    printf("PASS explicit gradient %u cases, %u pixels, lod0-3 and fractional mip/repeat/clamp, validation=%s\n",cases,cases*PIXELS,validation_unavailable?"unavailable":"0");return 0;
}
