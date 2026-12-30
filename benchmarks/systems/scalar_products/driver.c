#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 8192
struct Frame { uint8_t bytes[N]; uint64_t words[N]; };
extern void hue_byte(struct Frame*,size_t,uint8_t);
extern void hue_word(struct Frame*,size_t,uint64_t);
static void c_byte(struct Frame*f,size_t n,uint8_t g){for(size_t i=0;i<n;i++)f->bytes[i]=(f->bytes[i]%16u)*(g%16u);}
static void c_word(struct Frame*f,size_t n,uint64_t g){for(size_t i=0;i<n;i++)f->words[i]=(f->words[i]%UINT64_C(4294967296))*(g%UINT64_C(4294967296));}
static struct Frame a,b,initial;
static double ns(void){LARGE_INTEGER a,b;QueryPerformanceCounter(&a);QueryPerformanceFrequency(&b);return (double)a.QuadPart*1e9/(double)b.QuadPart;}
typedef void(*ByteFn)(struct Frame*,size_t,uint8_t);
typedef void(*WordFn)(struct Frame*,size_t,uint64_t);
static double time_b(ByteFn volatile k,struct Frame*f,size_t n,uint8_t g){double t=ns();for(unsigned i=0;i<2000;i++)k(f,n,g);return (ns()-t)/2000;}
static double time_w(WordFn volatile k,struct Frame*f,size_t n,uint64_t g){double t=ns();for(unsigned i=0;i<2000;i++)k(f,n,g);return (ns()-t)/2000;}
int32_t oracle(void){
 uint64_t x=UINT64_C(0x9faea123ffdbaad);
 const uint64_t edges[]={0,1,15,16,255,256,UINT32_MAX-1,UINT32_MAX,UINT64_C(4294967296),UINT64_MAX};
 for(size_t i=0;i<N;i++){x=x*UINT64_C(6364136223846793005)+1;initial.words[i]=i<sizeof edges/sizeof edges[0]?edges[i]:x;initial.bytes[i]=(uint8_t)(x>>48);}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,2047,2048,8191,8192};
 for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++)for(size_t g=0;g<sizeof edges/sizeof edges[0];g++){
  size_t n=sizes[z];a=initial;b=initial;hue_byte(&a,n,(uint8_t)edges[g]);c_byte(&b,n,(uint8_t)edges[g]);if(memcmp(&a,&b,sizeof a))return 1;
  a=initial;b=initial;hue_word(&a,n,edges[g]);c_word(&b,n,edges[g]);if(memcmp(&a,&b,sizeof a))return 2;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=8192;n*=n==256?8:4)for(unsigned g=0;g<5;g++){
  uint8_t gain=3+g*2;uint64_t wide=UINT32_MAX-(2*g);double s,t;
  a=initial;b=initial;if(g&1){t=time_b(c_byte,&b,n,gain);s=time_b(hue_byte,&a,n,gain);}else{s=time_b(hue_byte,&a,n,gain);t=time_b(c_byte,&b,n,gain);}if(memcmp(&a,&b,sizeof a))return 3;printf("%zu,byte%u,%.3f,%.3f\n",n,g,s,t);
  a=initial;b=initial;if(g&1){t=time_w(c_word,&b,n,wide);s=time_w(hue_word,&a,n,wide);}else{s=time_w(hue_word,&a,n,wide);t=time_w(c_word,&b,n,wide);}if(memcmp(&a,&b,sizeof a))return 4;printf("%zu,word%u,%.3f,%.3f\n",n,g,s,t);
 }
 return 0;
}
