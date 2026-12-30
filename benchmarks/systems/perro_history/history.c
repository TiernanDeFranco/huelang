#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#pragma clang fp contract(off)
#define N 8192
typedef struct {float x,y,z;} Vec3;
typedef struct {Vec3 position[N],previous[N];} Frame;
extern void hue_history(Frame*,size_t);
static void c_history(Frame*f,size_t n){for(size_t i=0;i<n;i++){Vec3 old=f->position[i];f->position[i].x=old.x+0.125f;f->previous[i]=old;}}
static Frame a,b,initial;
static void setup(Frame*f,unsigned variant){for(size_t i=0;i<N;i++){f->position[i]=(Vec3){((int)((i+variant)%101)-50)*0.125f,((int)(i%81)-40)*0.25f,((int)(i%37)-18)*0.5f};f->previous[i]=(Vec3){99.f,98.f,97.f};}}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return(double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*Kernel)(Frame*,size_t);
static double run(Kernel volatile k,Frame*f,size_t n){double t=ns();for(unsigned i=0;i<512;i++)k(f,n);return(ns()-t)/512;}
int32_t run_history(void){
 const size_t sizes[]={0,1,2,3,4,5,15,16,17,255,256,2047,2048,8191,8192};
 for(unsigned q=0;q<3;q++)for(unsigned j=0;j<sizeof sizes/sizeof sizes[0];j++){size_t n=sizes[j];setup(&initial,q);a=initial;b=initial;hue_history(&a,n);c_history(&b,n);if(memcmp(&a,&b,sizeof a))return 1;for(size_t i=0;i<n;i++){Vec3 v=initial.position[i];if(memcmp(&a.previous[i],&v,sizeof v)||a.position[i].x!=v.x+0.125f)return 2;}}
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*=(n==256?8:4))for(unsigned r=0;r<5;r++){setup(&a,r);b=a;double x,y;if(r&1){y=run(c_history,&b,n);x=run(hue_history,&a,n);}else{x=run(hue_history,&a,n);y=run(c_history,&b,n);}if(memcmp(&a,&b,sizeof a))return 3;printf("%zu,%u,%.3f,%.3f\n",n,r,x,y);}
 return 0;
}


#ifdef STANDALONE
int main(void){return run_history();}
#endif
