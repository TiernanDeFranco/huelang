#include <stdint.h>
#include <limits.h>
extern int8_t q8(int8_t),r8(int8_t);
extern int16_t q16(int16_t),r16(int16_t);
extern int32_t q32(int32_t),r32(int32_t);
extern int64_t q64(int64_t),r64(int64_t),mul64left(int64_t);
extern uint64_t udiv64(uint64_t),urem64(uint64_t),mul64(uint64_t);
int32_t oracle(void){
    for(int x=INT8_MIN;x<=INT8_MAX;x++)if(q8((int8_t)x)!=x/8||r8((int8_t)x)!=x%8)return 1;
    for(int x=INT16_MIN;x<=INT16_MAX;x++)if(q16((int16_t)x)!=x/32||r16((int16_t)x)!=x%32)return 2;
    const int32_t i32s[]={INT32_MIN,INT32_MIN+1,-1025,-1024,-1023,-1,0,1,1023,1024,1025,INT32_MAX};
    for(unsigned i=0;i<sizeof i32s/sizeof i32s[0];i++){int32_t x=i32s[i];if(q32(x)!=x/1024||r32(x)!=x%1024)return 3;}
    const int64_t i64s[]={INT64_MIN,INT64_MIN+1,-INT64_C(4611686018427387905),-INT64_C(4611686018427387904),-INT64_C(4611686018427387903),-1,0,1,INT64_C(4611686018427387903),INT64_C(4611686018427387904),INT64_MAX};
    const int64_t divisor=INT64_C(4611686018427387904);
    for(unsigned i=0;i<sizeof i64s/sizeof i64s[0];i++){int64_t x=i64s[i];if(q64(x)!=x/divisor||r64(x)!=x%divisor)return 4;}
    const uint64_t u64s[]={0,1,UINT64_C(9223372036854775807),UINT64_C(9223372036854775808),UINT64_MAX};
    for(unsigned i=0;i<sizeof u64s/sizeof u64s[0];i++){uint64_t x=u64s[i];if(udiv64(x)!=x/UINT64_C(9223372036854775808)||urem64(x)!=x%UINT64_C(9223372036854775808))return 5;}
    if(mul64(UINT64_C(1152921504606846975))!=UINT64_C(18446744073709551600)||mul64(13)!=208||mul64(UINT64_MAX)!=0)return 6;
    if(mul64left(-INT64_C(1152921504606846976))!=INT64_MIN||mul64left(INT64_C(1152921504606846975))!=INT64_MAX-7||mul64left(INT64_MIN)!=0)return 7;
    return 0;
}
