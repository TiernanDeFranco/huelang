#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#define N 8192
typedef struct{int64_t values[N];} Frame;
typedef void(*Kernel)(Frame*,size_t,int32_t,int32_t);
extern void hue_map(Frame*,size_t,int32_t,int32_t);
static __attribute__((noinline)) void c_map(Frame*f,size_t n,int32_t x,int32_t d){
 if(d<2||d>2147483520)return;
 for(size_t i=0;i<n;i++)f->values[i]=(int64_t)x/((int64_t)d+(int64_t)(i&127));
}
static Frame a,b,initial;
int32_t run_benchmark(void){
 const size_t sizes[]={0,1,2,3,5,63,64,127,128,129,255,256,2047,2048,8191,8192};
 const int32_t x[]={INT32_MIN,-65536,-1,0,1,65536,INT32_MAX};
 const int32_t d[]={-1,0,1,2,3,127,65536,2147483520,2147483521};
 for(size_t i=0;i<N;i++)initial.values[i]=(INT64_C(0x1234abcddcba4321)+i);
 for(unsigned i=0;i<7;i++)for(unsigned j=0;j<9;j++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  a=initial;b=initial;hue_map(&a,sizes[k],x[i],d[j]);c_map(&b,sizes[k],x[i],d[j]);
  if(memcmp(&a,&b,sizeof a))return 1;
 }
 return 0;
}

