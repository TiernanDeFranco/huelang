/* Actual HGM6 native boundary witness. These are raw standard F16 ABI words,
 * not hardware half arithmetic. Packet is compiler emitted from ordinary
 * nominal F16 unary negation. */
#include "../../std/src/gpu/native/resident_metal.m"
#include <stdio.h>
static uint8_t *read_file(const char *path,size_t *len){
    FILE *f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<36||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t *b=malloc((size_t)n);if(!b){fclose(f);return NULL;}
    if(fread(b,1,(size_t)n,f)!=(size_t)n){free(b);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return b;
}
int main(int argc,char **argv){@autoreleasepool{
    if(argc!=2)return 1;
    size_t n=0;uint8_t *p=read_file(argv[1],&n);
    if(!p||memcmp(p,"HGM6",4)||p[4]!=10)return 2;
    int32_t s=0;void *d=hue_gpu_resident_open(&s);if(!d||s)return 3;
    void *k=hue_gpu_resident_prepare(p,n,d,64,&s);if(!k||s)return 4;
    p[4]=4;void *bad=hue_gpu_resident_prepare(p,n,d,64,&s);
    if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 5;
    p[4]=10;p[3]='3';bad=hue_gpu_resident_prepare(p,n,d,64,&s);
    if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 6;
    p[3]='6';bad=hue_gpu_resident_prepare(p,n,d,63,&s);
    if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 7;
    bad=hue_gpu_resident_prepare(p,n-4,d,64,&s);if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 8;
    void *a=hue_gpu_resident_allocate(d,10,7,&s);if(!a||s)return 9;
    void *b=hue_gpu_resident_allocate(d,10,7,&s);if(!b||s)return 10;
    void *wrong=hue_gpu_resident_allocate(d,4,7,&s);if(!wrong||s)return 11;
    if(hue_gpu_resident_storage_bytes(a)!=14||hue_gpu_resident_storage_bytes(b)!=14)return 12;
    const HueGpuF16Bits in[7]={{0x7c01},{0xfc01},{0x7fff},{0x8000},{1},{0x7c00},{0}};
    const HueGpuF16Bits sent[7]={{0xfe55},{0xfe55},{0xfe55},{0xfe55},{0xfe55},{0xfe55},{0xfe55}};
    HueGpuF16Bits out[7];memcpy(out,sent,sizeof out);
    if(hue_gpu_resident_download_f16(a,out,7)!=RHI_ERROR_INVALID_STATE||memcmp(out,sent,sizeof out))return 13;
    if(hue_gpu_resident_upload_f16(a,in,7)!=RHI_OK||hue_gpu_resident_upload_f16(b,sent,7)!=RHI_OK)return 14;
    if(hue_gpu_resident_dispatch(k,a,wrong,3)!=RHI_ERROR_INVALID_ARGUMENT||
       hue_gpu_resident_upload_u16(a,(const uint16_t*)in,7)!=RHI_ERROR_INVALID_ARGUMENT)return 15;
    if(hue_gpu_resident_dispatch(k,a,b,3)!=RHI_OK||hue_gpu_resident_download_f16(b,out,7)!=RHI_OK)return 16;
    for(unsigned i=0;i<7;++i)if(out[i].raw!=(i<3?(in[i].raw^0x8000):sent[i].raw))return 17;
    hue_gpu_resident_close_device(d);hue_gpu_resident_close_buffer(wrong);hue_gpu_resident_close_buffer(b);hue_gpu_resident_close_buffer(a);hue_gpu_resident_close_kernel(k);
    free(p);return 0;
}}
