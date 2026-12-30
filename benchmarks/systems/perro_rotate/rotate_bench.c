#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <math.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {float x,y,z;} Vec3;
typedef struct {float x,y,z,w;} Quat;
typedef struct {Vec3 position,scale;Quat rotation;} Parent;
typedef struct {Parent parent;Vec3 local[N],world[N];} Frame;
extern void hue_rotate(Frame*,size_t);
static void c_rotate(Frame*f,size_t n){
 Parent p=f->parent;Quat q=p.rotation;
 float b2=(q.x*q.x+q.y*q.y)+q.z*q.z,ww=q.w*q.w-b2,tw=q.w*2.f;
 for(size_t i=0;i<n;i++){
  Vec3 v=f->local[i];float x=p.scale.x*v.x,y=p.scale.y*v.y,z=p.scale.z*v.z;
  float d=((x*q.x+y*q.y)+z*q.z)*2.f;
  float rx=(x*ww+q.x*d)+(q.y*z-q.z*y)*tw;
  float ry=(y*ww+q.y*d)+(q.z*x-q.x*z)*tw;
  float rz=(z*ww+q.z*d)+(q.x*y-q.y*x)*tw;
  f->world[i]=(Vec3){p.position.x+rx,p.position.y+ry,p.position.z+rz};
 }
}
static Vec3 oracle(Parent p,Vec3 v){
 Quat q=p.rotation;
 float x=p.scale.x*v.x,y=p.scale.y*v.y,z=p.scale.z*v.z;
 volatile float bxy=q.x*q.x+q.y*q.y;
 volatile float b2=bxy+q.z*q.z;
 volatile float ww=q.w*q.w-b2,tw=q.w*2.f;
 volatile float xy=x*q.x+y*q.y;
 volatile float d=(xy+z*q.z)*2.f;
 volatile float a=(x*ww+q.x*d)+(q.y*z-q.z*y)*tw;
 volatile float b=(y*ww+q.y*d)+(q.z*x-q.x*z)*tw;
 volatile float c=(z*ww+q.z*d)+(q.x*y-q.y*x)*tw;
 return (Vec3){p.position.x+a,p.position.y+b,p.position.z+c};
}
static int eqf(float a,float b){return (isnan(a)&&isnan(b))||!memcmp(&a,&b,sizeof a);}
static int eqv(Vec3 a,Vec3 b){return eqf(a.x,b.x)&&eqf(a.y,b.y)&&eqf(a.z,b.z);}
static Frame a,b;
static void setup(Frame*f,unsigned variant){
 f->parent.position=(Vec3){1.25f,-2.5f,0.75f};
 f->parent.scale=(Vec3){1.5f,0.5f,-2.f};
 Quat q=(Quat){0.5f,0.5f,0.5f,0.5f};
 if(variant%3==1)q=(Quat){0.f,0.f,0.70710677f,0.70710677f};
 if(variant%3==2)q=(Quat){0.f,1.f,0.f,0.f};
 f->parent.rotation=q;
 for(size_t i=0;i<N;i++){
  f->local[i]=(Vec3){((int)(i%101)-50)*0.125f,((int)(i%81)-40)*0.25f,((int)(i%37)-18)*0.5f};
  f->world[i]=(Vec3){99.f,98.f,97.f};
 }
}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){
 double t=ns();for(unsigned i=0;i<2000;i++){k(f,n);}return (ns()-t)/2000;
}
int32_t run_rotate_benchmark(void){
 const unsigned sizes[]={0,1,2,3,4,5,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<3;q++)for(unsigned k=0;k<sizeof sizes/sizeof sizes[0];k++){unsigned n=sizes[k];
  setup(&a,q);b=a;c_rotate(&b,n);hue_rotate(&a,n);for(size_t i=0;i<n;i++)if(!eqv(a.world[i],oracle(a.parent,a.local[i])))return 3;if(memcmp(a.world,b.world,sizeof a.world)){for(size_t i=0;i<N;i++)if(memcmp(&a.world[i],&b.world[i],sizeof(Vec3))){printf("q=%u n=%u i=%zu Hue %.9g %.9g %.9g C %.9g %.9g %.9g\n",q,n,i,a.world[i].x,a.world[i].y,a.world[i].z,b.world[i].x,b.world[i].y,b.world[i].z);break;}return 1;}
 }
 for(unsigned q=0;q<3;q++){
  setup(&a,q);a.local[0].x=-0.f;a.local[1].z=INFINITY;a.local[2].y=NAN;a.local[3].x=-INFINITY;
  b=a;c_rotate(&b,17);hue_rotate(&a,17);
  for(unsigned i=0;i<17;i++)if(!eqv(a.world[i],oracle(a.parent,a.local[i]))||!eqv(a.world[i],b.world[i]))return 4;
  if(memcmp(a.world+17,b.world+17,sizeof a.world-17*sizeof(Vec3)))return 5;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*= (n==256?8:4))for(unsigned r=0;r<5;r++){
  setup(&a,r);b=a;double x,y;
  if(r&1){y=run(c_rotate,&b,n);x=run(hue_rotate,&a,n);}else{x=run(hue_rotate,&a,n);y=run(c_rotate,&b,n);}
  if(memcmp(a.world,b.world,sizeof a.world))return 2;
  printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);
 }
 return 0;
}
#ifdef STANDALONE
int main(void){return run_rotate_benchmark();}
#endif
