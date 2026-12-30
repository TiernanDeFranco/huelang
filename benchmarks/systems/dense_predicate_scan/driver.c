#include <stdint.h>
#include <inttypes.h>
#include <stdio.h>
#include <windows.h>
#include <stddef.h>
#define CAP 65536
#define USERS 32508
#define ROUNDS 3599
struct ScanData { uint64_t values[CAP]; };
static struct ScanData dense,buckets;
static unsigned char tags[CAP];
extern size_t hue_count(const struct ScanData*,size_t,uint64_t);
static uint64_t mix(uint64_t x){x=(x^(x>>30))*UINT64_C(13787848793156543929);x=(x^(x>>27))*UINT64_C(10723151780598845931);return x^(x>>31);}
static __declspec(noinline) size_t c_dense(const struct ScanData *p,size_t len,uint64_t low){
    size_t n=0;for(size_t i=0;i<len;i++)n+=p->values[i]>=low;return n;
}
static __declspec(noinline) size_t c_bucket(const struct ScanData *p,size_t len,uint64_t low){
    size_t n=0;for(size_t i=0;i<len;i++)n+=(tags[i]!=0)&&(p->values[i]>=low);return n;
}
typedef size_t(*scan)(const struct ScanData*,size_t,uint64_t);
static double repeat(scan f,const struct ScanData *p,size_t len,uint64_t *checksum){
    LARGE_INTEGER a,b,freq; QueryPerformanceFrequency(&freq);QueryPerformanceCounter(&a);
    uint64_t sum=0;for(size_t i=0;i<ROUNDS;i++)sum+=f(p,len,(i*137)%10000);
    QueryPerformanceCounter(&b);*checksum=sum;return ((double)(b.QuadPart-a.QuadPart)*1e9/(double)freq.QuadPart)/ROUNDS;
}
int run(void){
    for(uint64_t i=0;i<USERS;i++){uint64_t key=2*i+7,v=mix(key^UINT64_C(0x1234))%10000;dense.values[i]=v;size_t at=(size_t)(mix(key)&(CAP-1));while(tags[at])at=(at+1)&(CAP-1);tags[at]=1;buckets.values[at]=v;}
    for(uint64_t threshold=0;threshold<=10000;threshold+=271){size_t a=hue_count(&dense,USERS,threshold),b=c_dense(&dense,USERS,threshold),c=c_bucket(&buckets,CAP,threshold);if(a!=b||b!=c){fprintf(stderr,"mismatch\n");return 1;}}
    if(hue_count(&dense,0,0)!=0||hue_count(&dense,USERS,10001)!=0||hue_count(&dense,USERS,0)!=USERS)return 2;
    for(int t=0;t<5;t++){uint64_t a,b,c;double x,y,z;
      if(t&1){z=repeat(c_bucket,&buckets,CAP,&c);y=repeat(c_dense,&dense,USERS,&b);x=repeat(hue_count,&dense,USERS,&a);}
      else{x=repeat(hue_count,&dense,USERS,&a);y=repeat(c_dense,&dense,USERS,&b);z=repeat(c_bucket,&buckets,CAP,&c);}
      if(a!=b||b!=c)return 3;printf("trial=%d hue_dense_ns=%.1f c_dense_ns=%.1f c_bucket_ns=%.1f checksum=%" PRIu64 "\n",t,x,y,z,a);}
    return 0;
}
