#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <math.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {float x,y,z,w;} Clip;
typedef struct {float x,y,z;} Ndc;
typedef struct {Clip clip[N];Ndc out[N];} Frame;
extern void hue_project(Frame*,size_t);
static void c_project(Frame*f,size_t n){
 const Clip *restrict a=f->clip;Ndc *restrict d=f->out;
 for(size_t i=0;i<n;i++){Clip v=a[i];d[i]=(Ndc){v.x/v.w,v.y/v.w,v.z/v.w};}
}
static float ref(float a,float b){volatile float den=b;return a/den;}
static int eqf(float a,float b){return (isnan(a)&&isnan(b))||!memcmp(&a,&b,sizeof a);}
static int eqv(Ndc a,Ndc b){return eqf(a.x,b.x)&&eqf(a.y,b.y)&&eqf(a.z,b.z);}
static Ndc expected(Frame*f,size_t i){Clip a=f->clip[i];return(Ndc){ref(a.x,a.w),ref(a.y,a.w),ref(a.z,a.w)};}
static Frame a,b;
static void setup(Frame*f,unsigned variant){
 for(size_t i=0;i<N;i++){
  f->clip[i]=(Clip){((int)(i%101)-50)*0.125f,((int)(i%81)-40)*0.25f,((int)(i%37)-18)*0.5f,((float)((i%101)+1)*0.25f+(float)variant)};
  f->out[i]=(Ndc){99.f,98.f,97.f};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<2000;i++){k(f,n);}return (ns()-t)/2000;}
int32_t run_projection_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,6,7,8,9,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<5;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  unsigned n=sizes[k];setup(&a,q);a.clip[0].x=-0.f;a.clip[0].w=2.f;a.clip[1].w=0.f;
  a.clip[2].w=-0.f;a.clip[3].w=NAN;a.clip[4].w=INFINITY;a.clip[5].x=-INFINITY;
  b=a;c_project(&b,n);hue_project(&a,n);
  for(size_t i=0;i<n;i++)if(!eqv(a.out[i],expected(&a,i))||!eqv(a.out[i],b.out[i]))return 1;
  if(memcmp(a.out+n,b.out+n,sizeof a.out-n*sizeof(Ndc)))return 2;
  if(memcmp(a.clip,b.clip,sizeof a.clip))return 3;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_project,&b,n);x=run(hue_project,&a,n);}else{x=run(hue_project,&a,n);y=run(c_project,&b,n);}
  if(memcmp(a.out,b.out,sizeof a.out))return 4;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_projection_benchmark();}
#endif
