/* Internal test only: inspect physical bytes to verify zero padding, logical
 * initialized-prefix admission and preservation. Packet comes from a real
 * compiler-emitted HGM5 artifact; no public API exposes the native storage. */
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
    size_t n=0;uint8_t *packet=read_file(argv[1],&n);
    if(!packet||memcmp(packet,"HGM5",4)||packet[4]!=8)return 2;
    int32_t s=0;void *d=hue_gpu_resident_open(&s);if(!d||s)return 3;
    void *k=hue_gpu_resident_prepare(packet,n,d,64,&s);if(!k||s)return 4;
    packet[4]=6;void *bad=hue_gpu_resident_prepare(packet,n,d,64,&s);if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 5;
    packet[4]=8;packet[3]='4';bad=hue_gpu_resident_prepare(packet,n,d,64,&s);if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 6;
    packet[3]='5';bad=hue_gpu_resident_prepare(packet,n,d,63,&s);if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 7;
    bad=hue_gpu_resident_prepare(packet,n-4,d,64,&s);if(bad||s!=RHI_ERROR_INVALID_ARGUMENT)return 8;
    ResidentBuffer *a=hue_gpu_resident_allocate(d,8,257,&s);if(!a||s)return 9;
    ResidentBuffer *b=hue_gpu_resident_allocate(d,8,257,&s);if(!b||s)return 10;
    if(a->storage.length!=260||b->storage.length!=260||a->initialized||b->initialized)return 11;
    uint8_t *aa=a->storage.contents,*bb=b->storage.contents;
    for(unsigned i=0;i<260;++i)if(aa[i]||bb[i])return 12;
    uint8_t values[257],out[257];for(unsigned i=0;i<257;++i)values[i]=(uint8_t)i;
    memset(out,0xa5,sizeof out);
    if(hue_gpu_resident_download_u8(b,out,1)!=RHI_ERROR_INVALID_STATE||out[0]!=0xa5)return 13;
    if(hue_gpu_resident_upload_u8(a,values,257)!=RHI_OK)return 14;
    for(unsigned i=0;i<257;++i)if(aa[i]!=values[i])return 15;
    for(unsigned i=257;i<260;++i)if(aa[i])return 16;
    const unsigned counts[]={0,1,3,4,5,257};
    for(unsigned j=0;j<sizeof counts/sizeof counts[0];++j){
        unsigned count=counts[j];
        if(hue_gpu_resident_dispatch(k,a,b,count)!=RHI_OK||b->initialized!=count)return 17;
        for(unsigned i=0;i<260;++i)if(bb[i]!=(i<count?(uint8_t)(values[i]+1u):0))return 18;
        if(count<257&&hue_gpu_resident_download_u8(b,out,257)!=RHI_ERROR_INVALID_STATE)return 19;
    }
    /* The preceding initialized 257-byte output survives a smaller dispatch:
     * change input prefix and overwrite only 3 bytes, preserving the fourth
     * byte in the same word and every byte after it. */
    const uint8_t prefix[]={22,33,44};
    if(hue_gpu_resident_upload_u8(a,prefix,3)!=RHI_OK)return 20;
    if(hue_gpu_resident_dispatch(k,a,b,3)!=RHI_OK||b->initialized!=257)return 21;
    if(hue_gpu_resident_download_u8(b,out,257)!=RHI_OK)return 22;
    for(unsigned i=0;i<257;++i)if(out[i]!=(uint8_t)((i<3?prefix[i]:values[i])+1u))return 23;
    for(unsigned i=257;i<260;++i)if(bb[i])return 24;
    hue_gpu_resident_close_device(d);
    hue_gpu_resident_close_buffer(b);hue_gpu_resident_close_buffer(a);hue_gpu_resident_close_kernel(k);
    free(packet);return 0;
}}
