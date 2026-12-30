#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <windows.h>
extern uint32_t hue_dispatch(uint8_t,uint8_t);
__attribute__((noinline)) static uint32_t c_dispatch(uint8_t opcode,uint8_t input){uint32_t op=opcode,v=input;if(op==1)return v*(op*19+3)+op*256;else if(op==2)return v*(op*11+7)+op*256;else if(op==3)return v*(op*5+9)+op*256;else if(op==4)return v*(op*13+2)+op*256;return v+op*256;}
#define N 8192
static uint8_t ops[N],vals[N];
static void setup(unsigned variant){uint32_t r=123456789u+variant;for(size_t i=0;i<N;i++){r=r*1664525u+1013904223u;ops[i]=(variant==0?1:variant==1?(r>>24)%6:variant==2?(i/32)%6:(r>>24));vals[i]=r>>16;}}
static uint32_t oracle(uint8_t op,uint8_t v){const unsigned coeff[]={1,22,29,24,54};return (uint32_t)op*256u+(uint32_t)v*(op<5?coeff[op]:1);}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return(double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef uint32_t(*Kernel)(uint8_t,uint8_t);
static volatile uint64_t sink;
static double run(Kernel volatile k,size_t n){uint64_t total=0;double t=ns();for(unsigned j=0;j<512;j++)for(size_t i=0;i<n;i++)total+=k(ops[i],vals[i]);sink=total;return(ns()-t)/512;}
int32_t run_dispatch(void){for(unsigned op=0;op<256;op++)for(unsigned val=0;val<256;val++)if(hue_dispatch(op,val)!=oracle(op,val)||c_dispatch(op,val)!=oracle(op,val))return 1;
 puts("size,variant,candidate_ns,c_ns");for(size_t n=256;n<=8192;n*=(n==256?8:4))for(unsigned r=0;r<5;r++){setup(r);double x,y;uint64_t expect=0;for(size_t i=0;i<n;i++)expect+=oracle(ops[i],vals[i]);expect*=512;if(r&1){y=run(c_dispatch,n);if(sink!=expect)return 2;x=run(hue_dispatch,n);}else{x=run(hue_dispatch,n);if(sink!=expect)return 2;y=run(c_dispatch,n);}if(sink!=expect)return 3;printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);}return 0;}
