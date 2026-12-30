#include <stdint.h>
#include <limits.h>
extern uint8_t mul_u8(uint8_t,uint8_t),sat_add_u8(uint8_t,uint8_t),sat_sub_u8(uint8_t,uint8_t);
extern uint16_t mul_u16(uint16_t,uint16_t);
extern int8_t mul_s8(int8_t,int8_t),sat_add_s8(int8_t,int8_t),sat_sub_s8(int8_t,int8_t);
extern int16_t mul_s16(int16_t,int16_t);
extern int32_t add_u8(uint8_t,uint8_t),sub_u8(uint8_t,uint8_t),add_s8(int8_t,int8_t),sub_s8(int8_t,int8_t),compare_s8(int8_t,int8_t);
extern int32_t div_u8(uint8_t,uint8_t),div_s8(int8_t,int8_t),div_u16(uint16_t,uint16_t),div_s16(int16_t,int16_t);
static int32_t canonical(int32_t x,int32_t max){return x < -max ? -max : x;}
static int32_t product(int32_t a,int32_t b,int32_t max){int64_t p=(int64_t)a*b;return (int32_t)((p+(p<0?-(max/2):max/2))/max);}
static int32_t clamp(int32_t x,int32_t min,int32_t max){return x<min?min:x>max?max:x;}
static int32_t checked(int32_t x,int32_t min,int32_t max){return x<min||x>max?999999:x;}
static int32_t quotient(int32_t a,int32_t b,int32_t max){
    if(b==0)return 999999;
    uint64_t ma=(uint64_t)(a<0?-a:a),mb=(uint64_t)(b<0?-b:b);
    if(ma>mb)return 999999;
    uint64_t scaled=ma*(uint64_t)max,q=scaled/mb,r=scaled%mb;
    if(r*2>mb||(r*2==mb&&(q&1)))q++;
    return ((a<0)!=(b<0))?-(int32_t)q:(int32_t)q;
}
int32_t oracle(void){
    for(int a=0;a<256;a++)for(int b=0;b<256;b++){
        if(mul_u8((uint8_t)a,(uint8_t)b)!=(a*b+127)/255)return 1;
        if(add_u8((uint8_t)a,(uint8_t)b)!=checked(a+b,0,255)||sub_u8((uint8_t)a,(uint8_t)b)!=checked(a-b,0,255))return 2;
        if(sat_add_u8((uint8_t)a,(uint8_t)b)!=clamp(a+b,0,255)||sat_sub_u8((uint8_t)a,(uint8_t)b)!=clamp(a-b,0,255))return 3;
        int8_t sa=(int8_t)(a-128),sb=(int8_t)(b-128);int32_t x=canonical(sa,127),y=canonical(sb,127);
        if(mul_s8(sa,sb)!=product(x,y,127))return 4;
        if(add_s8(sa,sb)!=checked(x+y,-127,127)||sub_s8(sa,sb)!=checked(x-y,-127,127))return 5;
        if(sat_add_s8(sa,sb)!=clamp(x+y,-127,127)||sat_sub_s8(sa,sb)!=clamp(x-y,-127,127))return 6;
        if(compare_s8(sa,sb)!=(x<y?-1:x>y?1:0))return 7;
        if(div_u8((uint8_t)a,(uint8_t)b)!=quotient(a,b,255)||div_s8(sa,sb)!=quotient(x,y,127))return 16;
    }
    uint32_t seed=7781;
    for(unsigned i=0;i<200000;i++){
        seed=seed*1664525u+1013904223u;uint16_t a=(uint16_t)seed;seed=seed*1664525u+1013904223u;uint16_t b=(uint16_t)seed;
        if(mul_u16(a,b)!=((uint64_t)a*b+32767)/65535)return 8;
        int16_t x=(int16_t)((int32_t)a-32768),y=(int16_t)((int32_t)b-32768);
        if(mul_s16(x,y)!=product(canonical(x,32767),canonical(y,32767),32767))return 9;
        if(div_u16(a,b)!=quotient(a,b,65535)||div_s16(x,y)!=quotient(canonical(x,32767),canonical(y,32767),32767))return 17;
    }
    if(mul_u16(65535,65535)!=65535||mul_s16(INT16_MIN,INT16_MIN)!=32767||mul_s16(INT16_MIN,32767)!=-32767)return 15;
    return 0;
}
