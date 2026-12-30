#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdlib.h>
#ifdef _WIN32
#include <windows.h>
static size_t page(void){SYSTEM_INFO s;GetSystemInfo(&s);return s.dwPageSize;}
static unsigned char* alloc(size_t n){unsigned char*p=VirtualAlloc(NULL,2*n,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);if(!p)return NULL;DWORD prev;if(!VirtualProtect(p+n,n,PAGE_NOACCESS,&prev)){VirtualFree(p,0,MEM_RELEASE);return NULL;}return p;}
static void drop(unsigned char*p,size_t n){(void)n;VirtualFree(p,0,MEM_RELEASE);}
#else
#include <sys/mman.h>
#include <unistd.h>
static size_t page(void){return (size_t)sysconf(_SC_PAGESIZE);}
static unsigned char*alloc(size_t n){unsigned char*p=mmap(NULL,2*n,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);if(p==MAP_FAILED)return NULL;if(mprotect(p+n,n,PROT_NONE)){munmap(p,2*n);return NULL;}return p;}
static void drop(unsigned char*p,size_t n){munmap(p,2*n);}
#endif

#include <math.h>
#pragma STDC FP_CONTRACT OFF
typedef void(*map_f32)(void*,size_t,float,float);
static uint32_t eval_f32(uint32_t raw,float g,float o){float x;memcpy(&x,&raw,sizeof x);volatile float mul=x*g;volatile float add=mul+o;volatile float denom=g+1.0;float z=add/denom;uint32_t r;memcpy(&r,&z,sizeof r);return r;}
static int exercise_f32(map_f32 f,size_t n){size_t pg=page(),sz=4;unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*ptr=base+pg-n*sz;uint32_t want[65],edges[]={0u,0x80000000u,1u,0x80000001u,0x3f800000u,0xbf800000u,0x7f7fffffu,0xff7fffffu,0x7f800000u,0xff800000u,0x7fc01234u};const float gains[]={-1.0,-0.0,0.5,2.0,INFINITY},offsets[]={0.0,-0.0,1.0,-1.0,0.5};for(unsigned g=0;g<5;g++)for(unsigned mode=0;mode<3;mode++){size_t count=mode==0?0:mode==1?n-1:n;ptr[-1]=0x6d;for(size_t j=0;j<n;j++){uint32_t v=edges[(j+g)%11];memcpy(ptr+j*sz,&v,sz);want[j]=j<count?eval_f32(v,gains[g],offsets[g]):v;}f(ptr,count,gains[g],offsets[g]);if(ptr[-1]!=0x6d){drop(base,pg);return 2;}for(size_t j=0;j<n;j++){uint32_t got;memcpy(&got,ptr+j*sz,sz);if(got!=want[j]){float a,b;memcpy(&a,&got,sz);memcpy(&b,&want[j],sz);if(j>=count||!isnan(a)||!isnan(b)){drop(base,pg);return 3;}}}}drop(base,pg);return 0;}
extern void run_f32_1(void*,size_t,float,float);
extern void run_f32_3(void*,size_t,float,float);
extern void run_f32_4(void*,size_t,float,float);
extern void run_f32_5(void*,size_t,float,float);
extern void run_f32_15(void*,size_t,float,float);
extern void run_f32_16(void*,size_t,float,float);
extern void run_f32_17(void*,size_t,float,float);
extern void run_f32_31(void*,size_t,float,float);
extern void run_f32_32(void*,size_t,float,float);
extern void run_f32_33(void*,size_t,float,float);
extern void run_f32_63(void*,size_t,float,float);
extern void run_f32_64(void*,size_t,float,float);
extern void run_f32_65(void*,size_t,float,float);
typedef void(*map_f64)(void*,size_t,double,double);
static uint64_t eval_f64(uint64_t raw,double g,double o){double x;memcpy(&x,&raw,sizeof x);volatile double mul=x*g;volatile double add=mul+o;volatile double denom=g+1.0;double z=add/denom;uint64_t r;memcpy(&r,&z,sizeof r);return r;}
static int exercise_f64(map_f64 f,size_t n){size_t pg=page(),sz=8;unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*ptr=base+pg-n*sz;uint64_t want[65],edges[]={0ull,0x8000000000000000ull,1ull,0x8000000000000001ull,0x3ff0000000000000ull,0xbff0000000000000ull,0x7fefffffffffffffull,0xffefffffffffffffull,0x7ff0000000000000ull,0xfff0000000000000ull,0x7ff8000000001234ull};const double gains[]={-1.0,-0.0,0.5,2.0,INFINITY},offsets[]={0.0,-0.0,1.0,-1.0,0.5};for(unsigned g=0;g<5;g++)for(unsigned mode=0;mode<3;mode++){size_t count=mode==0?0:mode==1?n-1:n;ptr[-1]=0x6d;for(size_t j=0;j<n;j++){uint64_t v=edges[(j+g)%11];memcpy(ptr+j*sz,&v,sz);want[j]=j<count?eval_f64(v,gains[g],offsets[g]):v;}f(ptr,count,gains[g],offsets[g]);if(ptr[-1]!=0x6d){drop(base,pg);return 2;}for(size_t j=0;j<n;j++){uint64_t got;memcpy(&got,ptr+j*sz,sz);if(got!=want[j]){double a,b;memcpy(&a,&got,sz);memcpy(&b,&want[j],sz);if(j>=count||!isnan(a)||!isnan(b)){drop(base,pg);return 3;}}}}drop(base,pg);return 0;}
extern void run_f64_1(void*,size_t,double,double);
extern void run_f64_3(void*,size_t,double,double);
extern void run_f64_4(void*,size_t,double,double);
extern void run_f64_5(void*,size_t,double,double);
extern void run_f64_15(void*,size_t,double,double);
extern void run_f64_16(void*,size_t,double,double);
extern void run_f64_17(void*,size_t,double,double);
extern void run_f64_31(void*,size_t,double,double);
extern void run_f64_32(void*,size_t,double,double);
extern void run_f64_33(void*,size_t,double,double);
extern void run_f64_63(void*,size_t,double,double);
extern void run_f64_64(void*,size_t,double,double);
extern void run_f64_65(void*,size_t,double,double);
int32_t exercise(void){
if(exercise_f32(run_f32_1,1))return 1;
if(exercise_f32(run_f32_3,3))return 2;
if(exercise_f32(run_f32_4,4))return 3;
if(exercise_f32(run_f32_5,5))return 4;
if(exercise_f32(run_f32_15,15))return 5;
if(exercise_f32(run_f32_16,16))return 6;
if(exercise_f32(run_f32_17,17))return 7;
if(exercise_f32(run_f32_31,31))return 8;
if(exercise_f32(run_f32_32,32))return 9;
if(exercise_f32(run_f32_33,33))return 10;
if(exercise_f32(run_f32_63,63))return 11;
if(exercise_f32(run_f32_64,64))return 12;
if(exercise_f32(run_f32_65,65))return 13;
if(exercise_f64(run_f64_1,1))return 14;
if(exercise_f64(run_f64_3,3))return 15;
if(exercise_f64(run_f64_4,4))return 16;
if(exercise_f64(run_f64_5,5))return 17;
if(exercise_f64(run_f64_15,15))return 18;
if(exercise_f64(run_f64_16,16))return 19;
if(exercise_f64(run_f64_17,17))return 20;
if(exercise_f64(run_f64_31,31))return 21;
if(exercise_f64(run_f64_32,32))return 22;
if(exercise_f64(run_f64_33,33))return 23;
if(exercise_f64(run_f64_63,63))return 24;
if(exercise_f64(run_f64_64,64))return 25;
if(exercise_f64(run_f64_65,65))return 26;
return 0;}