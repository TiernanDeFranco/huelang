#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#define N 8192
typedef struct{uint64_t values[N];} Frame;
typedef void(*Kernel)(Frame*,size_t,uint64_t);
extern void hue_divide(Frame*,size_t,uint64_t);
extern void hue_remainder(Frame*,size_t,uint64_t);
extern void hue_divide_direct(Frame*,size_t,uint64_t);
extern void hue_mixed(Frame*,size_t,uint16_t,uint8_t,uint64_t,uint64_t);
static __attribute__((noinline)) void c_divide(Frame*f,size_t n,uint64_t d){if(d!=16)return;for(size_t i=0;i<n;i++)f->values[i]/=d;}
static __attribute__((noinline)) void c_remainder(Frame*f,size_t n,uint64_t d){if(d!=16)return;for(size_t i=0;i<n;i++)f->values[i]%=d;}
static Frame a,b,initial;
int32_t run_benchmark(void){
 const size_t sizes[]={0,1,2,3,5,63,64,127,128,129,255,256,2047,2048,8191,8192};
 const uint64_t edge[]={0,1,15,16,17,UINT32_MAX,UINT64_C(1)<<63,UINT64_MAX};
 const uint64_t d[]={0,1,15,16,17,UINT64_MAX};
 uint64_t r=0x123456789abcdefULL;
 for(size_t i=0;i<N;i++){r=r*6364136223846793005ULL+1;initial.values[i]=i<8?edge[i]:r;}
 Kernel hue[]={hue_divide,hue_remainder,hue_divide_direct},c[]={c_divide,c_remainder,c_divide};
 for(unsigned j=0;j<6;j++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++)for(unsigned i=0;i<3;i++){
  a=initial;b=initial;hue[i](&a,sizes[k],d[j]);c[i](&b,sizes[k],d[j]);
  if(memcmp(&a,&b,sizeof a))return 1;
 }
 for(unsigned j=0;j<8;j++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  uint16_t gain=(uint16_t)(12345u*j);uint8_t pad=(uint8_t)(43u*j);
  uint64_t mask=edge[j],extra=UINT64_C(0x123412340000cafe)+(uint64_t)j;
  a=initial;b=initial;hue_mixed(&a,sizes[k],gain,pad,mask,extra);
  for(size_t i=0;i<sizes[k];i++)b.values[i]^=(uint64_t)gain^(uint64_t)pad^mask^extra;
  if(memcmp(&a,&b,sizeof a))return 2;
 }
 return 0;
}

