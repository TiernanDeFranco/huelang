#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 50000u
#define MISS UINT32_MAX
typedef struct {uint64_t frame;int32_t hp;float pos[3];} State;
typedef struct {uint64_t id,tag;State state;} Entry;
typedef struct {uint32_t sparse[N+1];Entry dense[N];} Table;
extern uint64_t hue_owner_read(State*),hue_owner_mut(State*);
extern uint64_t hue_state_read(Table*,uint64_t,uint32_t),hue_state_mut(Table*,uint64_t,uint32_t);
__attribute__((noinline)) static uint64_t c_owner_read(State*s){return s->frame;}
__attribute__((noinline)) static uint64_t c_owner_mut(State*s){return ++s->frame;}
static Entry* find(Table*t,uint64_t id,uint32_t cache){size_t i=cache;if(i>=N||t->dense[i].id!=id){size_t slot=(uint32_t)id;if(slot>N)return NULL;i=t->sparse[slot];if(i>=N||t->dense[i].id!=id)return NULL;}return t->dense[i].tag==17?&t->dense[i]:NULL;}
__attribute__((noinline)) static uint64_t c_state_read(Table*t,uint64_t id,uint32_t cache){Entry*e=find(t,id,cache);return e?e->state.frame:0;}
__attribute__((noinline)) static uint64_t c_state_mut(Table*t,uint64_t id,uint32_t cache){Entry*e=find(t,id,cache);return e?++e->state.frame:0;}
static Table a,b;static uint64_t id(uint32_t slot){return (UINT64_C(7)<<32)|slot;}
static void setup(Table*t){t->sparse[0]=MISS;for(uint32_t slot=1;slot<=N;slot++){uint32_t i=(slot*37u)%N;t->sparse[slot]=i;t->dense[i]=(Entry){id(slot),17,{slot,100,{1,2,3}}};}}
static int oracle(void){setup(&a);setup(&b);uint32_t owner=a.sparse[1];uint64_t inputs[]={id(1),id(2),id(N),id(0),id(N+1),id(1)+(UINT64_C(1)<<32)};for(size_t i=0;i<6;i++){uint32_t caches[]={owner,MISS,a.sparse[2]};for(unsigned j=0;j<3;j++){uint64_t x=hue_state_read(&a,inputs[i],caches[j]),y=c_state_read(&b,inputs[i],caches[j]);if(x!=y)return 1;x=hue_state_mut(&a,inputs[i],caches[j]);y=c_state_mut(&b,inputs[i],caches[j]);if(x!=y||memcmp(&a,&b,sizeof(a)))return 2;}}
 a.dense[owner].tag=b.dense[owner].tag=88;if(hue_state_read(&a,id(1),owner)!=0||hue_state_mut(&a,id(1),owner)!=0||memcmp(&a,&b,sizeof(a)))return 3;
 a.dense[owner].tag=b.dense[owner].tag=17;a.dense[owner].state.frame=b.dense[owner].state.frame=UINT64_MAX;if(hue_state_mut(&a,id(1),owner)!=0||c_state_mut(&b,id(1),owner)!=0||memcmp(&a,&b,sizeof(a)))return 4;
 State x={UINT64_MAX,100,{1,2,3}},y=x;if(hue_owner_read(&x)!=c_owner_read(&y)||hue_owner_mut(&x)!=c_owner_mut(&y)||memcmp(&x,&y,sizeof(x)))return 5;return 0;}
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return(double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef uint64_t(*Owner)(State*);typedef uint64_t(*Lookup)(Table*,uint64_t,uint32_t);static volatile uint64_t sink;
static double time_owner(Owner volatile f,State*s,size_t n){uint64_t sum=0;double start=ns();for(unsigned rep=0;rep<256;rep++)for(size_t i=0;i<n;i++)sum+=f(s);sink=sum;return(ns()-start)/256;}
static double time_lookup(Lookup volatile f,Table*t,size_t n,unsigned lane){uint64_t sum=0;uint32_t cached=t->sparse[1];double start=ns();for(unsigned rep=0;rep<256;rep++)for(size_t i=0;i<n;i++){uint32_t slot=lane==0?1:lane==1?2:1+(uint32_t)i;sum+=f(t,id(slot),lane==0?cached:MISS);}sink=sum;return(ns()-start)/256;}
int32_t run_state_bench(void){int status=oracle();if(status)return status;puts("size,variant,candidate_ns,c_ns,checksum");for(size_t n=1000;n<=50000;n=n==1000?10000:n==10000?50000:50001){for(unsigned variant=0;variant<8;variant++){int mut=variant%2;double x,y;uint64_t expected;setup(&a);setup(&b);if(variant<2){State*sa=&a.dense[a.sparse[1]].state,*sb=&b.dense[b.sparse[1]].state;Owner ca=mut?hue_owner_mut:hue_owner_read,cb=mut?c_owner_mut:c_owner_read;if(mut){y=time_owner(cb,sb,n);expected=sink;x=time_owner(ca,sa,n);}else{x=time_owner(ca,sa,n);expected=sink;y=time_owner(cb,sb,n);}}else{unsigned lane=(variant-2)/2;Lookup ca=mut?hue_state_mut:hue_state_read,cb=mut?c_state_mut:c_state_read;if(mut){y=time_lookup(cb,&b,n,lane);expected=sink;x=time_lookup(ca,&a,n,lane);}else{x=time_lookup(ca,&a,n,lane);expected=sink;y=time_lookup(cb,&b,n,lane);}}if(sink!=expected||memcmp(&a,&b,sizeof(a)))return 10+variant;printf("%zu,%u,%.3f,%.3f,%llu\n",n,variant,x,y,(unsigned long long)expected);}}return 0;}
