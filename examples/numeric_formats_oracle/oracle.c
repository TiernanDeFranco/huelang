#include <stdint.h>
#include <math.h>
#include <string.h>
#include <stdio.h>
#include <float.h>

extern uint16_t hue_f16_encode(double x),hue_bf16_encode(double x);
extern double hue_f16_decode(uint16_t x),hue_bf16_decode(uint16_t x);
extern uint8_t hue_f8e5m2_encode(double x),hue_f8e4m3fn_encode(double x);
extern double hue_f8e5m2_decode(uint8_t x),hue_f8e4m3fn_decode(uint8_t x);
extern uint8_t hue_unorm8_encode(float);
extern uint16_t hue_unorm16_encode(float);
extern int8_t hue_snorm8_encode(float);
extern int16_t hue_snorm16_encode(float);
extern float hue_unorm8_decode(uint8_t),hue_unorm16_decode(uint16_t),hue_snorm8_decode(int8_t),hue_snorm16_decode(int16_t);

typedef uint32_t (*Encode)(double);
typedef double (*Decode)(uint32_t);
#define WRAP(name,type) static uint32_t name##_enc(double x){return hue_##name##_encode(x);}static double name##_dec(uint32_t x){return hue_##name##_decode((type)x);}
WRAP(f16,uint16_t)
WRAP(bf16,uint16_t)
WRAP(f8e5m2,uint8_t)
WRAP(f8e4m3fn,uint8_t)

static uint64_t double_bits(double x){uint64_t b;memcpy(&b,&x,8);return b;}
static uint32_t float_bits(float x){uint32_t b;memcpy(&b,&x,4);return b;}
static double oracle_decode(unsigned raw,unsigned eb,unsigned fb,int bias,int finite_only){
    unsigned sign=raw>>(eb+fb),exp=(raw>>fb)&((1u<<eb)-1),frac=raw&((1u<<fb)-1);
    double magnitude;
    if(exp==((1u<<eb)-1) && (!finite_only || frac==((1u<<fb)-1))){
        magnitude=finite_only||frac?NAN:INFINITY;
    }else if(!exp){
        magnitude=ldexp((double)frac,1-bias-(int)fb);
    }else{
        magnitude=ldexp((double)((1u<<fb)+frac),(int)exp-bias-(int)fb);
    }
    return sign?-magnitude:magnitude;
}
static int test_float(Encode enc,Decode dec,unsigned eb,unsigned fb,int bias,int finite_only){
    unsigned width=1+eb+fb,sign=1u<<(width-1);
    unsigned max_finite=finite_only?sign-2:sign-(1u<<fb)-1;
    for(unsigned raw=0;raw<(1u<<width);++raw){
        double x=oracle_decode(raw,eb,fb,bias,finite_only),y=dec(raw);
        if(isnan(x)){
            if(!isnan(y))return 1;
        }else{
            if(double_bits(x)!=double_bits(y)){fprintf(stderr,"decode pattern %u\n",raw);return 2;}
            if(enc(y)!=raw){fprintf(stderr,"roundtrip pattern %u\n",raw);return 3;}
        }
    }
    for(unsigned raw=0;raw<max_finite;++raw){
        double x=oracle_decode(raw,eb,fb,bias,finite_only),y=oracle_decode(raw+1,eb,fb,bias,finite_only);
        double midpoint=(x+y)*0.5;
        unsigned expected=(raw&1)?raw+1:raw;
        if(enc(midpoint)!=expected || enc(nextafter(midpoint,-INFINITY))!=raw
           || enc(nextafter(midpoint,INFINITY))!=raw+1 || enc(-midpoint)!=(sign|expected)){
            fprintf(stderr,"midpoint pattern %u\n",raw);return 4;
        }
    }
    if(finite_only){
        if(enc(INFINITY)!=max_finite||enc(-INFINITY)!=(sign|max_finite))return 5;
    }else if(enc(INFINITY)!=max_finite+1||enc(-INFINITY)!=(sign|max_finite+1))return 6;
    if(!isnan(dec(enc(NAN))))return 7;
    return 0;
}
int32_t test_numeric_oracle(void){
    int status=test_float(f16_enc,f16_dec,5,10,15,0);if(status)return 10+status;
    status=test_float(bf16_enc,bf16_dec,8,7,127,0);if(status)return 20+status;
    status=test_float(f8e5m2_enc,f8e5m2_dec,5,2,15,0);if(status)return 30+status;
    status=test_float(f8e4m3fn_enc,f8e4m3fn_dec,4,3,7,1);if(status)return 40+status;
    for(unsigned n=0;n<=65535;++n){
        uint16_t u=(uint16_t)n;
        float expected=(float)((double)u/65535.0);
        if(float_bits(hue_unorm16_decode(u))!=float_bits(expected)||hue_unorm16_encode(expected)!=u)return 51;
        int16_t s=(int16_t)((int)n-32768),canonical=s==-32768?-32767:s;
        expected=(float)((double)canonical/32767.0);
        if(float_bits(hue_snorm16_decode(s))!=float_bits(expected)||hue_snorm16_encode(expected)!=canonical)return 52;
        if(n<=255){
            uint8_t v=(uint8_t)n;expected=(float)((double)v/255.0);
            if(float_bits(hue_unorm8_decode(v))!=float_bits(expected)||hue_unorm8_encode(expected)!=v)return 53;
            int8_t t=(int8_t)((int)n-128),c=t==-128?-127:t;
            expected=(float)((double)c/127.0);
            if(float_bits(hue_snorm8_decode(t))!=float_bits(expected)||hue_snorm8_encode(expected)!=c)return 54;
        }
    }
    return 0;
}
