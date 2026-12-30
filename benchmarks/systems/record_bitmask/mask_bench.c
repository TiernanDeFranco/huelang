#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 8192
typedef struct {uint32_t a,b,c,d;} Words;
typedef struct {uint32_t keep,set,toggle;Words words[N];} Frame;
extern void hue_mask(Frame*,size_t);
static uint32_t apply(uint32_t x,uint32_t keep,uint32_t set,uint32_t toggle){volatile uint32_t masked=x&keep;volatile uint32_t selected=masked|set;return selected^toggle;}
static void c_mask(Frame*f,size_t n){
 const uint32_t keep=f->keep,set=f->set,toggle=f->toggle;
 Words *restrict w=f->words;
 for(size_t i=0;i<n;i++){Words x=w[i];w[i]=(Words){((x.a&keep)|set)^toggle,((x.b&keep)|set)^toggle,((x.c&keep)|set)^toggle,((x.d&keep)|set)^toggle};}
}
static Frame a,b,orig;
static void setup(Frame*f,unsigned variant){
 const uint32_t keep[]={0xffffffffu,0,0x55555555u,0x00ff00ffu,0x87654321u},set[]={0,0xffffffffu,0x33333333u,0xf0f0f0f0u,1u},toggle[]={0,0xffffffffu,0x80808080u,0x01010101u,0xddddddddu};
 f->keep=keep[variant%5];f->set=set[variant%5];f->toggle=toggle[variant%5];
 uint32_t s=123456789u;for(size_t i=0;i<N;i++){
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
  for(size_t i=0;i<n;i++){Words x=orig.words[i],r=a.words[i];if(r.a!=apply(x.a,orig.keep,orig.set,orig.toggle)||r.b!=apply(x.b,orig.keep,orig.set,orig.toggle)||r.c!=apply(x.c,orig.keep,orig.set,orig.toggle)||r.d!=apply(x.d,orig.keep,orig.set,orig.toggle))return 1;}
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
