#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <math.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {float x,y,z;} Vec3;
typedef struct {float t;Vec3 first[N],second[N],out[N];} Frame;
extern void hue_blend(Frame*,size_t);
static void c_blend(Frame*f,size_t n){
 const Vec3 *restrict a=f->first,*restrict b=f->second;
 Vec3 *restrict d=f->out;float t=f->t;
 for(size_t i=0;i<n;i++){
  Vec3 x=a[i],y=b[i];d[i]=(Vec3){x.x+(y.x-x.x)*t,x.y+(y.y-x.y)*t,x.z+(y.z-x.z)*t};
 }
}
static float ref(float a,float b,float t){volatile float diff=b-a;volatile float product=diff*t;return a+product;}
static int eqf(float a,float b){return (isnan(a)&&isnan(b))||!memcmp(&a,&b,sizeof a);}
static int eqv(Vec3 a,Vec3 b){return eqf(a.x,b.x)&&eqf(a.y,b.y)&&eqf(a.z,b.z);}
static Vec3 expected(Frame*f,size_t i){Vec3 a=f->first[i],b=f->second[i];return (Vec3){ref(a.x,b.x,f->t),ref(a.y,b.y,f->t),ref(a.z,b.z,f->t)};}
static Frame a,b;
static void setup(Frame*f,unsigned variant){
 const float t[]={0.f,0.5f,0.33333334f,1.f,-0.5f};
 f->t=t[variant%5];
 for(size_t i=0;i<N;i++){
  f->first[i]=(Vec3){((int)(i%101)-50)*0.125f,((int)(i%81)-40)*0.25f,((int)(i%37)-18)*0.5f};
  f->second[i]=(Vec3){((int)(i%97)-48)*0.25f,((int)(i%41)-20)*0.5f,((int)(i%67)-33)*0.125f};
  f->out[i]=(Vec3){99.f,98.f,97.f};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<2000;i++){k(f,n);}return (ns()-t)/2000;}
int32_t run_blend_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,6,7,8,9,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<5;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  unsigned n=sizes[k];setup(&a,q);a.first[0].x=-0.f;a.second[0].x=0.f;
  a.first[1].y=INFINITY;a.second[2].z=NAN;a.first[3].x=-INFINITY;
  b=a;c_blend(&b,n);hue_blend(&a,n);
  for(size_t i=0;i<n;i++)if(!eqv(a.out[i],expected(&a,i))||!eqv(a.out[i],b.out[i]))return 1;
  if(memcmp(a.out+n,b.out+n,sizeof a.out-n*sizeof(Vec3)))return 2;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_blend,&b,n);x=run(hue_blend,&a,n);}else{x=run(hue_blend,&a,n);y=run(c_blend,&b,n);}
  if(memcmp(a.out,b.out,sizeof a.out))return 3;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_blend_benchmark();}
#endif
