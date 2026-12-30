#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
struct U128 {uint64_t lo,hi;};
struct I128 {struct U128 bits;};
struct F128 {uint64_t lo,hi;};
#define SMALL(T,W,F) struct T {W raw;}; extern struct T F(struct T x); _Static_assert(sizeof(struct T)==sizeof(W),"layout");
SMALL(F16,uint16_t,pass_f16)
SMALL(BF16,uint16_t,pass_bf16)
SMALL(F8E5M2,uint8_t,pass_f8a)
SMALL(F8E4M3FN,uint8_t,pass_f8b)
SMALL(UNorm8,uint8_t,pass_unorm8)
SMALL(UNorm16,uint16_t,pass_unorm16)
SMALL(SNorm8,int8_t,pass_snorm8)
SMALL(SNorm16,int16_t,pass_snorm16)
extern struct U128 pass_wide(struct U128);
extern struct I128 pass_int(struct I128);
extern struct F128 pass_quad(struct F128);
_Static_assert(sizeof(struct U128)==16 && offsetof(struct U128,hi)==8 && _Alignof(struct U128)==8,"wide layout");
_Static_assert(sizeof(struct I128)==16 && sizeof(struct F128)==16,"wide types");
#define CHECK_SMALL(NAME,F,T,N) do{struct NAME in={(T)(N)}; if(F(in).raw!=in.raw)return __LINE__;}while(0)
int32_t numeric_oracle(void){
    for(uint32_t i=0;i<65536;i++){
        CHECK_SMALL(F16,pass_f16,uint16_t,i);
        CHECK_SMALL(BF16,pass_bf16,uint16_t,i);
        CHECK_SMALL(UNorm16,pass_unorm16,uint16_t,i);
        CHECK_SMALL(SNorm16,pass_snorm16,int16_t,i);
        if(i<256){
            CHECK_SMALL(F8E5M2,pass_f8a,uint8_t,i);
            CHECK_SMALL(F8E4M3FN,pass_f8b,uint8_t,i);
            CHECK_SMALL(UNorm8,pass_unorm8,uint8_t,i);
            CHECK_SMALL(SNorm8,pass_snorm8,int8_t,i);
        }
    }
    uint64_t x=UINT64_C(0x8ffb123456789abc);
    for(unsigned i=0;i<4096;i++){
        x^=x<<13;x^=x>>7;x^=x<<17;
        struct U128 a={x,~x},b=pass_wide(a);
        if(a.lo!=b.lo||a.hi!=b.hi)return 1;
        struct I128 s={a},t=pass_int(s);
        if(s.bits.lo!=t.bits.lo||s.bits.hi!=t.bits.hi)return 2;
        struct F128 q={x,~x},r=pass_quad(q);
        if(q.lo!=r.lo||q.hi!=r.hi)return 3;
    }
    return 0;
}

struct F128 echo_quad(struct F128 x){return x;}
struct F16 echo_f16(struct F16 x){return x;}
struct F8E5M2 echo_f8a(struct F8E5M2 x){return x;}
struct UNorm8 echo_unorm8(struct UNorm8 x){return x;}
struct UNorm16 echo_unorm16(struct UNorm16 x){return x;}
struct SNorm16 echo_snorm16(struct SNorm16 x){return x;}
struct BF16 echo_bf16(struct BF16 x){return x;}
struct SNorm8 echo_snorm8(struct SNorm8 x){return x;}
struct I128 echo_int(struct I128 x){return x;}
struct F8E4M3FN echo_f8b(struct F8E4M3FN x){return x;}
struct U128 echo_wide(struct U128 x){return x;}
