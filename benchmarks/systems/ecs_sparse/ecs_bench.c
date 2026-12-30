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
#define SLOTS 16384
#define LIVE 4096
#define MISS INT32_MIN
typedef struct {size_t slot;uint32_t generation;} Key;
typedef struct {size_t len,rows[SLOTS];Key keys[CAP];int32_t values[CAP];} Store;
extern size_t hue_find(Store*,size_t,uint32_t);
extern int32_t hue_insert(Store*,size_t,uint32_t,int32_t),hue_remove(Store*,size_t,uint32_t);
static size_t c_find(Store*s,size_t slot,uint32_t gen){if(s->len>CAP||slot>=SLOTS)return CAP;size_t row=s->rows[slot];if(row>=s->len)return CAP;Key k=s->keys[row];return k.slot==slot&&k.generation==gen?row:CAP;}
static int32_t c_insert(Store*s,size_t slot,uint32_t gen,int32_t value){if(slot>=SLOTS||s->len>=CAP)return 0;size_t row=s->len;if(s->rows[slot]<row)return 0;s->keys[row]=(Key){slot,gen};s->values[row]=value;s->rows[slot]=row;s->len=row+1;return 1;}
static int32_t c_remove(Store*s,size_t slot,uint32_t gen){size_t row=c_find(s,slot,gen);if(row==CAP)return MISS;size_t last=s->len-1;int32_t result=s->values[row];if(row<last){Key moved=s->keys[last];if(moved.slot>=SLOTS||moved.slot==slot||s->rows[moved.slot]!=last)return MISS;s->keys[row]=moved;s->values[row]=s->values[last];s->rows[moved.slot]=row;}s->rows[slot]=CAP;s->len=last;return result;}
static Store a,b;
static uint32_t gold_gen[SLOTS];static int32_t gold_val[SLOTS];
static void setup(Store*s){memset(s,0,sizeof *s);for(size_t i=0;i<SLOTS;i++)s->rows[i]=CAP;for(size_t i=0;i<LIVE;i++){size_t slot=((i*733u)&(LIVE-1))*2; c_insert(s,slot,1,(int32_t)slot+10);}}
static int equal(Store*a,Store*b){if(a->len!=b->len||memcmp(a->rows,b->rows,sizeof a->rows))return 0;for(size_t i=0;i<a->len;i++)if(a->keys[i].slot!=b->keys[i].slot||a->keys[i].generation!=b->keys[i].generation||a->values[i]!=b->values[i])return 0;return 1;}
static int oracle(Store*s){size_t count=0;for(size_t slot=0;slot<SLOTS;slot++)if(gold_gen[slot]){count++;size_t row=s->rows[slot];if(row>=s->len||s->keys[row].slot!=slot||s->keys[row].generation!=gold_gen[slot]||s->values[row]!=gold_val[slot])return 0;}return count==s->len;}
static int validate(void){setup(&a);setup(&b);memset(gold_gen,0,sizeof gold_gen);for(size_t i=0;i<a.len;i++){size_t slot=a.keys[i].slot;gold_gen[slot]=1;gold_val[slot]=a.values[i];}if(!oracle(&a))return 0;
 for(size_t i=0;i<8192;i++){size_t slot=((i*733u)&(LIVE-1))*2;uint32_t old=gold_gen[slot];int32_t v=gold_val[slot];
 if(hue_find(&a,slot,old)!=c_find(&b,slot,old)||hue_find(&a,slot,old+1)!=CAP||hue_find(&a,slot+1,old)!=CAP||hue_find(&a,SLOTS,old)!=CAP)return 0;
 if(hue_insert(&a,slot,old,7)!=0||hue_insert(&a,SLOTS,old,7)!=0||hue_remove(&a,slot,old+1)!=MISS)return 0;
 if(hue_remove(&a,slot,old)!=v||c_remove(&b,slot,old)!=v)return 0;gold_gen[slot]=0;if(hue_find(&a,slot,old)!=CAP||hue_remove(&a,slot,old)!=MISS)return 0;
 int32_t next=(int32_t)(slot+i+20);if(!hue_insert(&a,slot,old+1,next)||!c_insert(&b,slot,old+1,next))return 0;gold_gen[slot]=old+1;gold_val[slot]=next;
 if(!equal(&a,&b)||!oracle(&a))return 0;
 }
 // A corrupt tail inverse may not be used to steal or move a live row.
 setup(&a);b=a;size_t victim=a.keys[0].slot,tail=a.keys[a.len-1].slot;a.rows[tail]=0;b=a;
 if(hue_remove(&a,victim,1)!=MISS||!equal(&a,&b))return 0;
 return 1;
}
typedef size_t(*Find)(Store*,size_t,uint32_t);typedef int32_t(*Insert)(Store*,size_t,uint32_t,int32_t);typedef int32_t(*Remove)(Store*,size_t,uint32_t);
static double run_find(Find volatile find,Store*s,uint64_t*sum){setup(s);uint64_t out=0;double begin=now_ns();for(unsigned j=0;j<128;j++)for(size_t i=0;i<4096;i++){size_t base=((i*733u+j)&(LIVE-1))*2;size_t slot=(i&3)==2?base+1:(i&3)==3?SLOTS:base;out+=find(s,slot,(i&3)==1?2:1);}*sum=out;return (now_ns()-begin)/128.;}
static double run_churn(Find volatile find,Insert volatile insert,Remove volatile remove,Store*s,uint64_t*sum){setup(s);uint64_t out=0;double begin=now_ns();for(unsigned j=0;j<128;j++)for(size_t i=0;i<512;i++){size_t slot=((i*733u)&(LIVE-1))*2;uint32_t gen=j+1;int32_t v=remove(s,slot,gen);out+=(uint32_t)v;out+=insert(s,slot,gen+1,(int32_t)(slot+j+20));out+=find(s,slot,gen);}*sum=out;return (now_ns()-begin)/128.;}
int32_t run_ecs_benchmark(void){if(!validate())return 1;printf("workload,candidate_ns_per_frame,c_ns_per_frame,checksum\n");for(int churn=0;churn<2;churn++)for(int r=0;r<7;r++){uint64_t x,y;double h,c;if(r&1){c=churn?run_churn(c_find,c_insert,c_remove,&b,&y):run_find(c_find,&b,&y);h=churn?run_churn(hue_find,hue_insert,hue_remove,&a,&x):run_find(hue_find,&a,&x);}else{h=churn?run_churn(hue_find,hue_insert,hue_remove,&a,&x):run_find(hue_find,&a,&x);c=churn?run_churn(c_find,c_insert,c_remove,&b,&y):run_find(c_find,&b,&y);}if(x!=y||!equal(&a,&b))return 2;printf("%s,%.3f,%.3f,%llu\n",churn?"churn":"lookup",h,c,(unsigned long long)x);}return 0;}
#ifdef STANDALONE
int main(void){return run_ecs_benchmark();}
#endif
