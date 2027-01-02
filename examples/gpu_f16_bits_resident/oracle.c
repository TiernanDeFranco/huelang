/* Independent exact representation oracle; no production CPU fallback.
 * The declared standard F16 is C-layout one u16, checked by the compiler. */
#include <stdint.h>
#include <stddef.h>
typedef struct { uint16_t raw; } F16Bits;
_Static_assert(sizeof(F16Bits)==2 && _Alignof(F16Bits)==2 && offsetof(F16Bits,raw)==0,"F16 C ABI layout");
int32_t fill_bits(F16Bits *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<65536;++i)out[i].raw=(uint16_t)i;
    out[65536].raw=0xfc01;return 1;
}
static uint16_t expected(uint32_t index){
    uint16_t raw=index==65536?0xfc01:(uint16_t)index;
    return raw^0x8000;
}
int32_t check_partial(const F16Bits *out,uint64_t n,uint32_t count){
    if(n!=65537||count>65537)return 0;
    for(uint32_t i=0;i<n;++i)if(out[i].raw!=(i<count?expected(i):64683))return 0;
    return 1;
}
int32_t check_bits(const F16Bits *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i)if(out[i].raw!=expected(i))return 0;
    return 1;
}
