#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <math.h>
#if defined(TUNED_C)
#include <immintrin.h>
#endif
#ifdef _WIN32
#include <windows.h>
static double now_ns(void){LARGE_INTEGER t,hz;QueryPerformanceCounter(&t);QueryPerformanceFrequency(&hz);return (double)t.QuadPart*1e9/(double)hz.QuadPart;}
#else
#include <time.h>
static double now_ns(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return (double)t.tv_sec*1e9+t.tv_nsec;}
#endif
#define N 20000
#define QUERIES 64
#define FRAMES 20
typedef struct {float x[N],y[N];uint32_t hits[N];} Frame;
extern size_t hue_query(Frame*,size_t);
static size_t c_query(Frame*f,size_t origin){
 float ox=f->x[origin],oy=f->y[origin];
 size_t n=0,i=0;
#if TUNED_C == 4
 const __m128 x=_mm_set1_ps(ox),y=_mm_set1_ps(oy),lo=_mm_set1_ps(-8.f),hi=_mm_set1_ps(8.f);
 for(;i+4<=N;i+=4){
  __m128 dx=_mm_sub_ps(_mm_loadu_ps(f->x+i),x),dy=_mm_sub_ps(_mm_loadu_ps(f->y+i),y);
  unsigned bits=(unsigned)_mm_movemask_ps(_mm_and_ps(_mm_and_ps(_mm_cmpge_ps(dx,lo),_mm_cmple_ps(dx,hi)),_mm_and_ps(_mm_cmpge_ps(dy,lo),_mm_cmple_ps(dy,hi))));
  while(bits){unsigned lane=(unsigned)__builtin_ctz(bits);f->hits[n++]=(uint32_t)(i+lane);bits&=bits-1;}
 }
#elif TUNED_C == 8
 const __m256 x=_mm256_set1_ps(ox),y=_mm256_set1_ps(oy),lo=_mm256_set1_ps(-8.f),hi=_mm256_set1_ps(8.f);
 for(;i+8<=N;i+=8){
  __m256 dx=_mm256_sub_ps(_mm256_loadu_ps(f->x+i),x),dy=_mm256_sub_ps(_mm256_loadu_ps(f->y+i),y);
  unsigned bits=(unsigned)_mm256_movemask_ps(_mm256_and_ps(_mm256_and_ps(_mm256_cmp_ps(dx,lo,_CMP_GE_OQ),_mm256_cmp_ps(dx,hi,_CMP_LE_OQ)),_mm256_and_ps(_mm256_cmp_ps(dy,lo,_CMP_GE_OQ),_mm256_cmp_ps(dy,hi,_CMP_LE_OQ))));
  while(bits){unsigned lane=(unsigned)__builtin_ctz(bits);f->hits[n++]=(uint32_t)(i+lane);bits&=bits-1;}
 }
#endif
 for(;i<N;i++){
  float dx=f->x[i]-ox,dy=f->y[i]-oy;
  if(dx>=-8.f && dx<=8.f && dy>=-8.f && dy<=8.f) f->hits[n++]=(uint32_t)i;
 }
 return n;
}
static size_t reference(Frame*f,size_t origin,uint32_t*out){
 double x=f->x[origin],y=f->y[origin];
 size_t n=0;
 for(uint32_t i=0;i<N;i++){double dx=(double)f->x[i]-x,dy=(double)f->y[i]-y;if(dx>=-8.0&&dx<=8.0&&dy>=-8.0&&dy<=8.0)out[n++]=i;}
 return n;
}
static Frame a,b;
static uint32_t gold[N];
static void setup(Frame*f){
 for(size_t i=0;i<N;i++){
#if DENSE
  f->x[i]=(float)(i%8);f->y[i]=(float)((i/8)%8);
#else
  f->x[i]=(float)(i%200)*4.f;f->y[i]=(float)(i/200)*4.f;
#endif
  f->hits[i]=0;
 }
}
typedef size_t(*Query)(Frame*,size_t);
static int exact_query(size_t origin){
 memset(a.hits,0xa5,sizeof a.hits);memset(b.hits,0xa5,sizeof b.hits);
 size_t e=reference(&a,origin,gold),n=hue_query(&a,origin),m=c_query(&b,origin);
 if(n!=e||m!=e||memcmp(a.hits,gold,n*sizeof(uint32_t))||memcmp(b.hits,gold,m*sizeof(uint32_t)))return 0;
 for(size_t i=n;i<N;i++) if(a.hits[i]!=UINT32_C(0xa5a5a5a5)||b.hits[i]!=UINT32_C(0xa5a5a5a5))return 0;
 return 1;
}
static int validate_edges(void){
 // Independent scalar result and exact initialized tail on all-hit, no-hit,
 // signed zero, inclusive boundary and NaN/Infinity inputs.
 for(size_t i=0;i<N;i++){a.x[i]=0.f;a.y[i]=-0.f;}
 b=a;if(!exact_query(0))return 0;
 a.x[0]=NAN;b=a;if(!exact_query(0))return 0;
 a.x[0]=0.f;a.y[0]=0.f;a.x[1]=8.f;a.y[1]=-8.f;
 a.x[2]=8.25f;a.x[3]=INFINITY;a.y[4]=-INFINITY;a.x[5]=NAN;
 b=a;if(!exact_query(0)||!exact_query(3))return 0;
 uint32_t seed=UINT32_C(0x94d049bb);
 for(size_t i=0;i<N;i++){
  seed=seed*UINT32_C(1664525)+UINT32_C(1013904223);a.x[i]=(float)((int32_t)(seed%129)-64)*0.25f;
  seed=seed*UINT32_C(1664525)+UINT32_C(1013904223);a.y[i]=(float)((int32_t)(seed%129)-64)*0.25f;
 }
 b=a;for(size_t j=0;j<QUERIES;j++)if(!exact_query(j*(N/QUERIES)))return 0;
 return 1;
}
static int validate(int moves){
 setup(&a);setup(&b);
 for(size_t t=0;t<4;t++){
  float dx=(t&1)?0.5f:-0.5f;
  for(size_t j=0;j<QUERIES;j++){
   size_t origin=j*(N/QUERIES);
   if(!exact_query(origin))return 0;
   if(moves){a.x[origin]+=dx;b.x[origin]+=dx;}
  }
 }
 return !memcmp(a.x,b.x,sizeof a.x);
}
static double run(Query volatile q,Frame*f,int moves,size_t*hits){
 setup(f);
 size_t sum=0;double start=now_ns();
 for(size_t t=0;t<FRAMES;t++){
  float dx=(t&1)?0.5f:-0.5f;
  for(size_t j=0;j<QUERIES;j++){size_t origin=j*(N/QUERIES);sum+=q(f,origin);if(moves)f->x[origin]+=dx;}
 }
 double end=now_ns();*hits=sum;
 return (end-start)/(double)FRAMES;
}
int32_t run_query_benchmark(void){
 if(!validate_edges()||!validate(0)||!validate(1))return 1;
 printf("moves,candidate_ns_per_frame,c_ns_per_frame,hits\n");
 for(int moves=0;moves<=1;moves++){
  for(int r=0;r<5;r++){
   double h,c;size_t n,m;
   if(r&1){c=run(c_query,&b,moves,&m);h=run(hue_query,&a,moves,&n);}
   else{h=run(hue_query,&a,moves,&n);c=run(c_query,&b,moves,&m);}
   if(n!=m||memcmp(a.x,b.x,sizeof a.x))return 2;
   printf("%d,%.3f,%.3f,%zu\n",moves,h,c,n);
  }
 }
 return 0;
}

#ifdef STANDALONE
int main(void){return run_query_benchmark();}
#endif
