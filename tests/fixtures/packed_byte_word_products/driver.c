#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define N 8192
struct Frame { uint8_t bytes[N]; uint64_t words[N]; int8_t signed_bytes[N]; int64_t signed_words[N]; };
extern void hue_signed_byte(struct Frame*,size_t,int8_t);
extern void hue_signed_word(struct Frame*,size_t,int64_t);
extern void hue_byte(struct Frame*,size_t,uint8_t);
extern void hue_word(struct Frame*,size_t,uint64_t);
static void c_byte(struct Frame*f,size_t n,uint8_t g){for(size_t i=0;i<n;i++)f->bytes[i]=(f->bytes[i]%16u)*(g%16u);}
static void c_word(struct Frame*f,size_t n,uint64_t g){for(size_t i=0;i<n;i++)f->words[i]=(f->words[i]%UINT64_C(4294967296))*(g%UINT64_C(4294967296));}
static struct Frame a,b,initial;
static const int64_t signed_edges[]={INT64_MIN,INT64_MIN+1,-2147483649LL,-2147483648LL,-128,-127,-8,-7,-1,0,1,7,8,127,128,2147483647LL,2147483648LL,INT64_MAX};
int32_t oracle(void){
 uint64_t x=UINT64_C(0x9faea123ffdbaad);
 const uint64_t edges[]={0,1,15,16,255,256,UINT32_MAX-1,UINT32_MAX,UINT64_C(4294967296),UINT64_MAX};
 for(size_t i=0;i<N;i++){x=x*UINT64_C(6364136223846793005)+1;initial.words[i]=i<sizeof edges/sizeof edges[0]?edges[i]:x;initial.bytes[i]=(uint8_t)(x>>48); initial.signed_bytes[i]=(int8_t)(x>>48); initial.signed_words[i]=i<sizeof signed_edges/sizeof signed_edges[0]?signed_edges[i]:(int64_t)x;}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,2047,2048,8191,8192};
 for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++)for(size_t g=0;g<sizeof edges/sizeof edges[0];g++){
  size_t n=sizes[z];a=initial;b=initial;hue_byte(&a,n,(uint8_t)edges[g]);c_byte(&b,n,(uint8_t)edges[g]);if(memcmp(&a,&b,sizeof a))return 1;
  a=initial;b=initial;hue_word(&a,n,edges[g]);c_word(&b,n,edges[g]);if(memcmp(&a,&b,sizeof a))return 2;
 }
 for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++)for(size_t g=0;g<sizeof signed_edges/sizeof signed_edges[0];g++){
  size_t n=sizes[z];const int8_t bg=(int8_t)signed_edges[g];const int64_t wg=signed_edges[g];
  a=initial;b=initial;hue_signed_byte(&a,n,bg);for(size_t i=0;i<n;i++)b.signed_bytes[i]=(int8_t)((b.signed_bytes[i]%8)*(bg%8));if(memcmp(&a,&b,sizeof a))return 3;
  a=initial;b=initial;hue_signed_word(&a,n,wg);for(size_t i=0;i<n;i++)b.signed_words[i]=(b.signed_words[i]%2147483648LL)*(wg%2147483648LL);if(memcmp(&a,&b,sizeof a))return 4;
 }
 return 0;
}

