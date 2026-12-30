#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <math.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {float x,y,z;} Vec3;
typedef struct {float dt;Vec3 velocity[N],position[N];} Frame;
extern void hue_integrate(Frame*,size_t);
static void c_integrate(Frame*f,size_t n){
 const Vec3 *restrict v=f->velocity;
 Vec3 *restrict p=f->position;float dt=f->dt;
 for(size_t i=0;i<n;i++){
  Vec3 speed=v[i],pos=p[i];p[i]=(Vec3){pos.x+speed.x*dt,pos.y+speed.y*dt,pos.z+speed.z*dt};
 }
}
static float ref(float p,float v,float dt){volatile float product=v*dt;return p+product;}
static int eqf(float a,float b){return (isnan(a)&&isnan(b))||!memcmp(&a,&b,sizeof a);}
static int eqv(Vec3 a,Vec3 b){return eqf(a.x,b.x)&&eqf(a.y,b.y)&&eqf(a.z,b.z);}
static Vec3 expected(const Frame*f,size_t i){Vec3 p=f->position[i],v=f->velocity[i];return (Vec3){ref(p.x,v.x,f->dt),ref(p.y,v.y,f->dt),ref(p.z,v.z,f->dt)};}
static Frame a,b,original;
static void setup(Frame*f,unsigned variant){
 const float dt[]={0.f,0.5f,0.33333334f,1.f,-0.5f};
 f->dt=dt[variant%5];
 for(size_t i=0;i<N;i++){
  f->velocity[i]=(Vec3){((int)(i%101)-50)*0.125f,((int)(i%81)-40)*0.25f,((int)(i%37)-18)*0.5f};
  f->position[i]=(Vec3){((int)(i%97)-48)*0.25f,((int)(i%41)-20)*0.5f,((int)(i%67)-33)*0.125f};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<2000;i++){k(f,n);}return (ns()-t)/2000;}
int32_t run_integrate_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,6,7,8,9,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<5;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){
  unsigned n=sizes[k];setup(&original,q);original.velocity[0].x=-0.f;original.position[0].x=0.f;
  original.velocity[1].y=INFINITY;original.position[2].z=NAN;original.velocity[3].x=-INFINITY;
  a=original;b=original;c_integrate(&b,n);hue_integrate(&a,n);
  for(size_t i=0;i<n;i++)if(!eqv(a.position[i],expected(&original,i))||!eqv(a.position[i],b.position[i]))return 1;
  if(memcmp(a.position+n,original.position+n,sizeof a.position-n*sizeof(Vec3)))return 2;
  if(memcmp(a.velocity,original.velocity,sizeof a.velocity))return 3;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_integrate,&b,n);x=run(hue_integrate,&a,n);}else{x=run(hue_integrate,&a,n);y=run(c_integrate,&b,n);}
  if(memcmp(a.position,b.position,sizeof a.position)||memcmp(a.velocity,b.velocity,sizeof a.velocity))return 4;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_integrate_benchmark();}
#endif
