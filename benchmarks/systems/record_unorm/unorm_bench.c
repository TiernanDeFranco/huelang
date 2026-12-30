#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 8192
typedef struct {uint32_t a,b,c,d;} Words;
typedef struct {Words words[N];} Frame;
extern void hue_mask(Frame*,size_t);
static uint32_t apply(uint32_t x){volatile uint32_t masked=(x>>16)&255u;volatile uint32_t scaled=masked*257u;return scaled+1u;}
static void c_mask(Frame*f,size_t n){
 Words *restrict w=f->words;
 for(size_t i=0;i<n;i++){Words x=w[i];w[i]=(Words){((x.a>>16)&255u)*257u+1u,((x.b>>16)&255u)*257u+1u,((x.c>>16)&255u)*257u+1u,((x.d>>16)&255u)*257u+1u};}
}
static Frame a,b,orig;
static void setup(Frame*f,unsigned variant){
 uint32_t s=123456789u+variant;for(size_t i=0;i<N;i++){
  s=s*1664525u+1013904223u; f->words[i]=(Words){s,s^0x80000000u,~s,s*3u};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<2001;i++){k(f,n);}return (ns()-t)/2001;}
int32_t run_mask_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,6,7,8,9,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<5;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  unsigned n=sizes[k];setup(&orig,q);orig.words[0]=(Words){0,0xffffffffu,0x80000000u,0x7fffffffu};a=orig;b=orig;c_mask(&b,n);hue_mask(&a,n);
  for(size_t i=0;i<n;i++){Words x=orig.words[i],r=a.words[i];if(r.a!=apply(x.a)||r.b!=apply(x.b)||r.c!=apply(x.c)||r.d!=apply(x.d))return 1;}
  if(memcmp(a.words,b.words,sizeof a.words)||memcmp(a.words+n,orig.words+n,sizeof a.words-n*sizeof(Words)))return 2;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_mask,&b,n);x=run(hue_mask,&a,n);}else{x=run(hue_mask,&a,n);y=run(c_mask,&b,n);}
  if(memcmp(a.words,b.words,sizeof a.words))return 3;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_mask_benchmark();}
#endif
