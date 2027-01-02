/* Direct native boundary witness: real compiler-emitted HGM2 and HGM3
 * artifacts for the same kernel, not arbitrary caller-authorized Hue bytes. */
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
extern void *hue_gpu_resident_open(int32_t *);
extern void *hue_gpu_resident_prepare(const uint8_t *,uint64_t,void *,uint32_t,int32_t *);
extern void *hue_gpu_resident_allocate(void *,uint32_t,uint32_t,int32_t *);
extern uint64_t hue_gpu_resident_storage_bytes(void *);
extern void hue_gpu_resident_close_buffer(void *);
extern void hue_gpu_resident_close_kernel(void *);
extern void hue_gpu_resident_close_device(void *);
static uint8_t *read_file(const char *path,size_t *len){
    FILE *f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<36||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t *b=malloc((size_t)n);if(!b){fclose(f);return NULL;}
    if(fread(b,1,(size_t)n,f)!=(size_t)n){free(b);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return b;
}
int main(int argc,char **argv){
    if(argc!=3)return 1;
    size_t n2=0,n3=0;uint8_t *hgm2=read_file(argv[1],&n2),*hgm3=read_file(argv[2],&n3);
    if(!hgm2||!hgm3||memcmp(hgm2,"HGM2",4)||memcmp(hgm3,"HGM3",4))return 2;
    int32_t s=0;void *d=hue_gpu_resident_open(&s);if(!d||s)return 3;
    void *k=hue_gpu_resident_prepare(hgm2,n2,d,64,&s);
    if(k||s!=-1){if(k)hue_gpu_resident_close_kernel(k);return 4;}
    k=hue_gpu_resident_prepare(hgm3,n3,d,64,&s);
    if(!k||s)return 5;
    hue_gpu_resident_close_kernel(k);
    /* Typed packet cannot relabel packed data as a prior 32-bit kind. */
    hgm3[4]=3;k=hue_gpu_resident_prepare(hgm3,n3,d,64,&s);
    if(k||s!=-1){if(k)hue_gpu_resident_close_kernel(k);return 6;}
    hgm3[4]=4;k=hue_gpu_resident_prepare(hgm3,n3,d,63,&s);
    if(k||s!=-1){if(k)hue_gpu_resident_close_kernel(k);return 7;}
    k=hue_gpu_resident_prepare(hgm3,n3-4,d,64,&s);
    if(k||s!=-1){if(k)hue_gpu_resident_close_kernel(k);return 8;}
    void *b=hue_gpu_resident_allocate(d,4,7,&s);
    if(!b||s||hue_gpu_resident_storage_bytes(b)!=14)return 9;
    hue_gpu_resident_close_device(d);hue_gpu_resident_close_buffer(b);
    free(hgm2);free(hgm3);return 0;
}
