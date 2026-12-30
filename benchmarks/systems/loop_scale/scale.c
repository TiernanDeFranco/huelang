#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 8192
typedef struct {uint32_t samples[N];} Frame;
extern void hue_scale(Frame*,size_t,uint8_t);
static void c_scale(Frame*f,size_t n,uint8_t gain){for(size_t i=0;i<n;i++)f->samples[i]=(f->samples[i]%256)*(uint32_t)((uint32_t)gain*53+7)+((uint32_t)gain*53+7);}
static Frame a,b,initial;
static void setup(Frame*f,unsigned variant){uint32_t r=123456789u+variant;for(size_t i=0;i<N;i++){r=r*1664525u+1013904223u;f->samples[i]=r;}}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return(double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t,uint8_t);
static double run(Kernel volatile k,Frame*f,size_t n,uint8_t gain){double t=ns();for(unsigned i=0;i<512;i++)k(f,n,gain);return(ns()-t)/512;}
int32_t run_scale(void){const size_t sizes[]={0,1,2,3,4,5,15,16,17,255,256,2047,2048,8191,8192};const uint8_t gains[]={0,1,127,128,255};for(unsigned q=0;q<5;q++)for(unsigned j=0;j<sizeof sizes/sizeof sizes[0];j++){size_t n=sizes[j];setup(&initial,q);a=initial;b=initial;hue_scale(&a,n,gains[q]);c_scale(&b,n,gains[q]);if(memcmp(&a,&b,sizeof a))return 1;uint64_t coeff=(uint64_t)gains[q]*53+7;for(size_t i=0;i<n;i++)if(a.samples[i]!=((initial.samples[i]&255u)+1)*coeff)return 2;}
 puts("size,variant,candidate_ns,c_ns");for(size_t n=256;n<=8192;n*=(n==256?8:4))for(unsigned r=0;r<5;r++){setup(&a,r);b=a;double x,y;if(r&1){y=run(c_scale,&b,n,gains[r]);x=run(hue_scale,&a,n,gains[r]);}else{x=run(hue_scale,&a,n,gains[r]);y=run(c_scale,&b,n,gains[r]);}if(memcmp(&a,&b,sizeof a))return 3;printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);}return 0;}
