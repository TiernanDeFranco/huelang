#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <windows.h>
extern uint64_t hue_ring(uint64_t,uint64_t);
__attribute__((noinline)) static uint64_t c_ring(uint64_t x,uint64_t cap){if(!cap)return 0;if(cap<=UINT64_MAX/2&&x<cap*2)return x%cap;return x%cap;}
#define N 8192
static uint64_t xs[N],caps[N];
static uint64_t oracle(uint64_t x,uint64_t cap){return cap?x%cap:0;}
static void setup(unsigned q){uint32_t r=123456789u+q;for(size_t i=0;i<N;i++){r=r*1664525u+1013904223u;uint64_t cap=q==0?17:1+(r%255);uint64_t x=(r>>8)%(2*cap);if(q==2&&i%5==0)x+=2*cap;if(q==3)x+=2*cap;if(q==4){cap=UINT64_C(0x8000000000000000)+r;x=UINT64_MAX-r;}xs[i]=x;caps[i]=cap;}}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return(double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef uint64_t(*Kernel)(uint64_t,uint64_t);static volatile uint64_t sink;
static double run(Kernel volatile k,size_t n){uint64_t total=0;double t=ns();for(unsigned j=0;j<512;j++)for(size_t i=0;i<n;i++)total+=k(xs[i],caps[i]);sink=total;return(ns()-t)/512;}
int32_t run_ring(void){for(uint64_t cap=0;cap<256;cap++)for(uint64_t x=0;x<512;x++)if(hue_ring(x,cap)!=oracle(x,cap)||c_ring(x,cap)!=oracle(x,cap))return 1;
 uint64_t extreme[]={0,1,17,UINT32_MAX,UINT64_MAX/2,UINT64_MAX/2+1,UINT64_MAX-1,UINT64_MAX};for(int i=0;i<8;i++)for(int j=0;j<8;j++)if(hue_ring(extreme[i],extreme[j])!=oracle(extreme[i],extreme[j]))return 2;
 puts("size,variant,candidate_ns,c_ns");for(size_t n=256;n<=8192;n*=(n==256?8:4))for(unsigned r=0;r<5;r++){setup(r);double x,y;uint64_t expect=0;for(size_t i=0;i<n;i++)expect+=oracle(xs[i],caps[i]);expect*=512;if(r&1){y=run(c_ring,n);if(sink!=expect)return 3;x=run(hue_ring,n);}else{x=run(hue_ring,n);if(sink!=expect)return 3;y=run(c_ring,n);}if(sink!=expect)return 4;printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);}return 0;}
