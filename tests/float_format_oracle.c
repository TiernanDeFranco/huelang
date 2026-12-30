#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include <stdio.h>
#include <math.h>
uint64_t hue_fmt_float32(float,uint8_t*,uint64_t);
uint64_t hue_fmt_float64(double,uint8_t*,uint64_t);
static int test64(uint64_t bits){
 double v;memcpy(&v,&bits,8);uint8_t b[41];memset(b,0xAA,sizeof b);
 uint64_t n=hue_fmt_float64(v,b,40);if(!n||n>40||b[n]!=0xAA){fprintf(stderr,"bad64 %llx n=%llu sentinel=%u\n",(unsigned long long)bits,(unsigned long long)n,b[n]);return 1;}
 if(n>1){uint8_t guard[1]={0xCC};if(hue_fmt_float64(v,guard,1)!=0||guard[0]!=0xCC)return 2;}
 b[n]=0;char *end;double parsed=strtod((char*)b,&end);uint64_t got;memcpy(&got,&parsed,8);
 if(*end||(!isnan(v)&&bits!=got)||(isnan(v)&&!isnan(parsed))){fprintf(stderr,"64 %llx -> %s -> %llx\n",(unsigned long long)bits,b,(unsigned long long)got);return 3;}return 0;
}
static int test32(uint32_t bits){
 float v;memcpy(&v,&bits,4);uint8_t b[41];memset(b,0xAA,sizeof b);
 uint64_t n=hue_fmt_float32(v,b,40);if(!n||n>40||b[n]!=0xAA){fprintf(stderr,"bad32 %x n=%llu sentinel=%u\n",bits,(unsigned long long)n,b[n]);return 4;}
 if(n>1){uint8_t guard[1]={0xCC};if(hue_fmt_float32(v,guard,1)!=0||guard[0]!=0xCC)return 5;}
 b[n]=0;char *end;float parsed=strtof((char*)b,&end);uint32_t got;memcpy(&got,&parsed,4);
 if(*end||(!isnan(v)&&bits!=got)||(isnan(v)&&!isnan(parsed))){fprintf(stderr,"32 %x -> %s -> %x\n",bits,b,got);return 6;}return 0;
}
int main(void){
 const uint64_t edge64[]={0,UINT64_C(0x8000000000000000),1,UINT64_C(0x0010000000000000),UINT64_C(0x000fffffffffffff),UINT64_C(0x7fefffffffffffff),UINT64_C(0x7ff0000000000000),UINT64_C(0xfff0000000000000),UINT64_C(0x7ff8000000000000),UINT64_C(0x3fb999999999999a),UINT64_C(0x3ff0000000000001)};
 const uint32_t edge32[]={0,0x80000000u,1,0x00800000u,0x007fffffu,0x7f7fffffu,0x7f800000u,0xff800000u,0x7fc00000u,0x3dcccccdu,0x3f800001u};
 for(unsigned i=0;i<sizeof(edge64)/sizeof(*edge64);i++){int r=test64(edge64[i]);if(r)return r;}
 for(unsigned i=0;i<sizeof(edge32)/sizeof(*edge32);i++){int r=test32(edge32[i]);if(r)return r;}
 uint64_t r=UINT64_C(0x7346a09ff0be1234);
 for(unsigned i=0;i<2048;i++){r=r*UINT64_C(6364136223846793005)+1;int e=test64(r);if(e)return e;e=test32((uint32_t)(r>>16));if(e)return e;}
 puts("4118 IEEE round-trip and refusal cases passed");return 0;
}

