// Exact std adapter mock; no shader or GPU claim from this test.
// Compile from repository root with -I std/src/gpu/native.
#include "map.c"
#include <assert.h>

struct rhi { int reserved; };
static struct rhi device;
static int creates,runs,closes,corrupt,signed_mode;
static void *open_device(uint32_t a,uint32_t b,int32_t*s)
{(void)a;(void)b;*s=RHI_OK;return &device;}
void *hue_test_open(uint32_t a,uint32_t b,int32_t*s){return open_device(a,b,s);}
HUE_GPU_MAP_FACTORY(test_metal,hue_test_open,1)
HUE_GPU_MAP_FACTORY(test_other,hue_test_open,0)
rhi_result_t rhi_create_compute(rhi_t*d,const uint32_t*w,size_t bytes,uint32_t width,uint32_t cap,uint32_t*out)
{assert(d==&device&&w&&bytes==20&&width==7&&cap==3);++creates;*out=23;return RHI_OK;}
rhi_result_t rhi_destroy_compute(rhi_t*d,uint32_t handle)
{assert(d==&device&&handle==23);return RHI_OK;}
void rhi_shutdown(rhi_t*d){assert(d==&device);++closes;}
rhi_result_t rhi_run_compute(rhi_t*d,uint32_t handle,const uint32_t*in,uint32_t*out,uint32_t count)
{
    assert(d==&device&&handle==23&&count==3);++runs;
    if(signed_mode){assert(in[0]==0xffff8000u&&in[1]==0xffffffffu&&in[2]==32767);}
    else{assert(in[0]==0&&in[1]==65535&&in[2]==32768);}
    memcpy(out,in,count*4);
    if(corrupt)out[2]=65536;
    return RHI_OK;
}
static void setword(unsigned char*p,uint32_t x){
    for(unsigned i=0;i<4;++i)p[i]=(unsigned char)(x>>(8*i));
}
int main(void){
    unsigned char p[36]={0};int32_t s=99;
    setword(p,HUE_GPU_MAP_NATIVE16_PACKET);setword(p+4,HUE_GPU_MAP_U16);
    setword(p+8,20);setword(p+12,7);
    assert(!test_other_bytes(p,sizeof p,7,3,&s)&&s==RHI_ERROR_UNSUPPORTED&&creates==0);
    setword(p,HUE_GPU_MAP_PACKET);
    assert(!test_metal_bytes(p,sizeof p,7,3,&s)&&s==RHI_ERROR_INVALID_ARGUMENT&&creates==0);
    setword(p,HUE_GPU_MAP_NATIVE16_PACKET);setword(p+4,HUE_GPU_MAP_U32);
    assert(!test_metal_bytes(p,sizeof p,7,3,&s)&&s==RHI_ERROR_INVALID_ARGUMENT&&creates==0);
    setword(p+4,HUE_GPU_MAP_U16);
    assert(!test_metal_bytes(p,sizeof p,8,3,&s)&&s==RHI_ERROR_INVALID_ARGUMENT&&creates==0);
    void*k=test_metal_bytes(p,sizeof p,7,3,&s);assert(k&&s==RHI_OK&&creates==1);
    uint16_t in[]={0,65535,32768},out[]={13,13,13};
    int16_t si[]={-32768,-1,32767},so[]={13,13,13};
    assert(hue_gpu_map_i16(k,si,3,so,3)==RHI_ERROR_INVALID_ARGUMENT&&runs==0);
    assert(so[0]==13&&so[1]==13&&so[2]==13);
    assert(hue_gpu_map_u16(k,in,3,out,2)==RHI_ERROR_INVALID_ARGUMENT&&runs==0);
    assert(hue_gpu_map_u16(k,in,4,out,4)==RHI_ERROR_LIMIT&&runs==0);
    assert(hue_gpu_map_u16(k,NULL,0,NULL,0)==RHI_OK&&runs==0);
    corrupt=1;assert(hue_gpu_map_u16(k,in,3,out,3)==RHI_ERROR_BACKEND&&runs==1);
    assert(out[0]==13&&out[1]==13&&out[2]==13);
    corrupt=0;assert(hue_gpu_map_u16(k,in,3,out,3)==RHI_OK&&runs==2);
    assert(memcmp(in,out,sizeof in)==0);hue_gpu_map_close(k);assert(closes==1);
    setword(p+4,HUE_GPU_MAP_I16);signed_mode=1;
    k=test_metal_bytes(p,sizeof p,7,3,&s);assert(k&&s==RHI_OK&&creates==2);
    corrupt=1;assert(hue_gpu_map_i16(k,si,3,so,3)==RHI_ERROR_BACKEND&&runs==3);
    assert(so[0]==13&&so[1]==13&&so[2]==13);
    corrupt=0;assert(hue_gpu_map_i16(k,si,3,so,3)==RHI_OK&&runs==4);
    assert(memcmp(si,so,sizeof si)==0);hue_gpu_map_close(k);assert(closes==2);
    return 0;
}
