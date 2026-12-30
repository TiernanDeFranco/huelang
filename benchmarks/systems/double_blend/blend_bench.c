#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <math.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {double x,y,z;} Vec3;
typedef struct {double t;Vec3 first[N],out[N];} Frame;
extern void hue_blend(Frame*,size_t);
static void c_blend(Frame*f,size_t n){
 const Vec3 *restrict v=f->first;
 Vec3 *restrict p=f->out;double t=f->t;
 for(size_t i=0;i<n;i++){
  Vec3 speed=v[i],pos=p[i];p[i]=(Vec3){pos.x+(speed.x-pos.x)*t,pos.y+(speed.y-pos.y)*t,pos.z+(speed.z-pos.z)*t};
 }
}
static double ref(double p,double v,double t){volatile double delta=v-p;volatile double product=delta*t;return p+product;}
static int eqf(double a,double b){return (isnan(a)&&isnan(b))||!memcmp(&a,&b,sizeof a);}
static int eqv(Vec3 a,Vec3 b){return eqf(a.x,b.x)&&eqf(a.y,b.y)&&eqf(a.z,b.z);}
static Vec3 expected(const Frame*f,size_t i){Vec3 p=f->out[i],v=f->first[i];return (Vec3){ref(p.x,v.x,f->t),ref(p.y,v.y,f->t),ref(p.z,v.z,f->t)};}
static Frame a,b,original;
static void setup(Frame*f,unsigned variant){
 const double t[]={0.0,0.5,0.3333333333333333,1.0,-0.5};
 f->t=t[variant%5];
 for(size_t i=0;i<N;i++){
  f->first[i]=(Vec3){((int)(i%101)-50)*0.125,((int)(i%81)-40)*0.25,((int)(i%37)-18)*0.5};
  f->out[i]=(Vec3){((int)(i%97)-48)*0.25,((int)(i%41)-20)*0.5,((int)(i%67)-33)*0.125};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<2000;i++){k(f,n);}return (ns()-t)/2000;}
int32_t run_blend_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,6,7,8,9,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<5;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  unsigned n=sizes[k];setup(&original,q);original.first[0].x=-0.0;original.out[0].x=0.0;
  original.first[1].y=INFINITY;original.out[2].z=NAN;original.first[3].x=-INFINITY;
  a=original;b=original;c_blend(&b,n);hue_blend(&a,n);
  for(size_t i=0;i<n;i++)if(!eqv(a.out[i],expected(&original,i))||!eqv(a.out[i],b.out[i]))return 1;
  if(memcmp(a.out+n,original.out+n,sizeof a.out-n*sizeof(Vec3)))return 2;
  if(memcmp(a.first,original.first,sizeof a.first))return 3;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_blend,&b,n);x=run(hue_blend,&a,n);}else{x=run(hue_blend,&a,n);y=run(c_blend,&b,n);}
  if(memcmp(a.out,b.out,sizeof a.out)||memcmp(a.first,b.first,sizeof a.first))return 4;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_blend_benchmark();}
#endif
