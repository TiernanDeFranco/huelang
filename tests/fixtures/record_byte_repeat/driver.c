#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define N 257
typedef struct {uint16_t a,b,c,d;} Words16;
typedef struct {Words16 words[N];} Frame16;
typedef struct {uint32_t a,b,c,d;} Words32;
typedef struct {Words32 words[N];} Frame32;
extern void call_low16(Frame16*,size_t);
static int test_low16(void){ Frame16 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words16){(uint16_t)s,(uint16_t)~s,(uint16_t)(s>>8),(uint16_t)(s*3u)};}a.words[0]=(Words16){0,UINT16_MAX,255,256};b=a;call_low16(&a,n);for(size_t j=0;j<n;j++){Words16 *w=&b.words[j];w->a=(uint16_t)((((uint64_t)w->a>>0)&255u)*257u);w->b=(uint16_t)((((uint64_t)w->b>>0)&255u)*257u);w->c=(uint16_t)((((uint64_t)w->c>>0)&255u)*257u);w->d=(uint16_t)((((uint64_t)w->d>>0)&255u)*257u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_high16(Frame16*,size_t);
static int test_high16(void){ Frame16 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words16){(uint16_t)s,(uint16_t)~s,(uint16_t)(s>>8),(uint16_t)(s*3u)};}a.words[0]=(Words16){0,UINT16_MAX,255,256};b=a;call_high16(&a,n);for(size_t j=0;j<n;j++){Words16 *w=&b.words[j];w->a=(uint16_t)((((uint64_t)w->a>>8)&255u)*257u);w->b=(uint16_t)((((uint64_t)w->b>>8)&255u)*257u);w->c=(uint16_t)((((uint64_t)w->c>>8)&255u)*257u);w->d=(uint16_t)((((uint64_t)w->d>>8)&255u)*257u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_low32(Frame32*,size_t);
static int test_low32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_low32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>0)&255u)*257u);w->b=(uint32_t)((((uint64_t)w->b>>0)&255u)*257u);w->c=(uint32_t)((((uint64_t)w->c>>0)&255u)*257u);w->d=(uint32_t)((((uint64_t)w->d>>0)&255u)*257u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_middle32(Frame32*,size_t);
static int test_middle32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_middle32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>16)&255u)*65793u);w->b=(uint32_t)((((uint64_t)w->b>>16)&255u)*65793u);w->c=(uint32_t)((((uint64_t)w->c>>16)&255u)*65793u);w->d=(uint32_t)((((uint64_t)w->d>>16)&255u)*65793u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_high32(Frame32*,size_t);
static int test_high32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_high32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>24)&255u)*16843009u);w->b=(uint32_t)((((uint64_t)w->b>>24)&255u)*16843009u);w->c=(uint32_t)((((uint64_t)w->c>>24)&255u)*16843009u);w->d=(uint32_t)((((uint64_t)w->d>>24)&255u)*16843009u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_odd_shift32(Frame32*,size_t);
static int test_odd_shift32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_odd_shift32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>5)&255u)*257u);w->b=(uint32_t)((((uint64_t)w->b>>5)&255u)*257u);w->c=(uint32_t)((((uint64_t)w->c>>5)&255u)*257u);w->d=(uint32_t)((((uint64_t)w->d>>5)&255u)*257u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_narrow_mask32(Frame32*,size_t);
static int test_narrow_mask32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_narrow_mask32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>16)&127u)*257u);w->b=(uint32_t)((((uint64_t)w->b>>16)&127u)*257u);w->c=(uint32_t)((((uint64_t)w->c>>16)&127u)*257u);w->d=(uint32_t)((((uint64_t)w->d>>16)&127u)*257u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
extern void call_other_factor32(Frame32*,size_t);
static int test_other_factor32(void){ Frame32 a,b; const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,63,64,65,255,256,257}; uint32_t s=1234567; for(unsigned seed=0;seed<7;seed++)for(size_t k=0;k<sizeof(sizes)/sizeof(sizes[0]);k++){size_t n=sizes[k];for(size_t j=0;j<N;j++){s=s*1664525u+1013904223u;a.words[j]=(Words32){(uint32_t)s,(uint32_t)~s,(uint32_t)(s>>8),(uint32_t)(s*3u)};}a.words[0]=(Words32){0,UINT32_MAX,255,256};b=a;call_other_factor32(&a,n);for(size_t j=0;j<n;j++){Words32 *w=&b.words[j];w->a=(uint32_t)((((uint64_t)w->a>>16)&255u)*258u);w->b=(uint32_t)((((uint64_t)w->b>>16)&255u)*258u);w->c=(uint32_t)((((uint64_t)w->c>>16)&255u)*258u);w->d=(uint32_t)((((uint64_t)w->d>>16)&255u)*258u);}if(memcmp(&a,&b,sizeof a)!=0)return 1;}return 0;}
int32_t run_oracles(void){
if(test_low16())return 1;
if(test_high16())return 2;
if(test_low32())return 3;
if(test_middle32())return 4;
if(test_high32())return 5;
if(test_odd_shift32())return 6;
if(test_narrow_mask32())return 7;
if(test_other_factor32())return 8;
return 0;}
