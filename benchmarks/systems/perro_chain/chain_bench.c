#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
static double now_ns(void){LARGE_INTEGER t,hz;QueryPerformanceCounter(&t);QueryPerformanceFrequency(&hz);return (double)t.QuadPart*1e9/(double)hz.QuadPart;}
#else
#include <time.h>
static double now_ns(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return (double)t.tv_sec*1e9+t.tv_nsec;}
#endif
#define CAP 8192
#define FRAMES 500
typedef struct {float x,y,z;} Vec3;
typedef struct {Vec3 translations[CAP],world[CAP];} Frame;
extern void hue_chain(Frame*,size_t);
static Frame a,b;
static void c_chain(Frame*f,size_t n){
 if(!n)return;Vec3 sum=f->translations[0];f->world[0]=sum;
 for(size_t i=1;i<n;i++){Vec3 v=f->translations[i];sum=(Vec3){sum.x+v.x,sum.y+v.y,sum.z+v.z};f->world[i]=sum;}
}
static void setup(Frame*f){for(size_t i=0;i<CAP;i++){f->translations[i]=(Vec3){(float)(i%17)*.25f,(float)(i%11)*.5f,.5f};}memset(f->world,0xa5,sizeof f->world);}
static int validate(size_t n,int random){
 setup(&a);if(random){uint32_t seed=17;for(size_t i=0;i<CAP;i++){
  seed=seed*1664525u+1013904223u;a.translations[i].x=(float)((int)(seed%129)-64)*.25f;
  seed=seed*1664525u+1013904223u;a.translations[i].y=(float)((int)(seed%129)-64)*.125f;
  seed=seed*1664525u+1013904223u;a.translations[i].z=(float)((int)(seed%129)-64)*.5f;
 }}b=a;
 hue_chain(&a,n);c_chain(&b,n);
 if(memcmp(&a,&b,sizeof a))return 0;
 double x=0,y=0,z=0;for(size_t i=0;i<n;i++){
  x+=(double)a.translations[i].x;y+=(double)a.translations[i].y;z+=(double)a.translations[i].z;
  if(a.world[i].x!=(float)x||a.world[i].y!=(float)y||a.world[i].z!=(float)z)return 0;
 }
 for(size_t i=n;i<CAP;i++){unsigned char *s=(unsigned char*)&a.world[i];for(size_t j=0;j<sizeof(Vec3);j++)if(s[j]!=0xa5)return 0;}
 return 1;
}
typedef void(*Chain)(Frame*,size_t);
static double run(Chain volatile fn,Frame*f,size_t n){
 setup(f);double t=now_ns();for(size_t j=0;j<FRAMES;j++){f->translations[0].x+=(j&1)?-.5f:.5f;fn(f,n);}return (now_ns()-t)/FRAMES;
}
int32_t run_chain_benchmark(void){
 for(size_t i=0;i<=9;i++)if(!validate(i,0)||!validate(i,1))return 1;
 printf("nodes,candidate_ns_per_frame,c_ns_per_frame\n");
 size_t ns[]={256,2048,8192};for(size_t j=0;j<3;j++){
 size_t n=ns[j];if(!validate(n,0)||!validate(n,1))return 2;
 for(int r=0;r<7;r++){double h,c;if(r&1){c=run(c_chain,&b,n);h=run(hue_chain,&a,n);}else{h=run(hue_chain,&a,n);c=run(c_chain,&b,n);}if(memcmp(&a,&b,sizeof a))return 3;printf("%zu,%.3f,%.3f\n",n,h,c);}
 }return 0;
}
#ifdef STANDALONE
int main(void){return run_chain_benchmark();}
#endif
