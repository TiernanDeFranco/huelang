/* Independent edge/vector oracle for the fixture only. */
#include <stdint.h>
#include <string.h>
static uint64_t raw_value(uint32_t i){
    const uint64_t edges[]={
        UINT64_C(0),UINT64_C(1),UINT64_MAX,UINT64_MAX-1,
        UINT64_C(0x8000000000000000),UINT64_C(0x7fffffffffffffff),
        UINT64_C(0x8000000000000001),UINT64_C(0x7ffffffffffffffe),
        UINT64_C(0x100000000),UINT64_C(0xffffffff),UINT64_C(0xffffffff00000000),
        UINT64_C(0xaaaaaaaaaaaaaaaa),UINT64_C(0x5555555555555555),
        UINT64_C(100),UINT64_C(101),UINT64_MAX-99,UINT64_MAX-100
    };
    if(i<sizeof edges/sizeof edges[0])return edges[i];
    uint64_t x=(uint64_t)i*UINT64_C(0x9e3779b97f4a7c15);
    x=(x^(x>>30))*UINT64_C(0xbf58476d1ce4e5b9);
    x=(x^(x>>27))*UINT64_C(0x94d049bb133111eb);
    return x^(x>>31);
}
int32_t fill_u64(uint64_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i)out[i]=raw_value(i);
    return 1;
}
int32_t fill_i64(int64_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i){uint64_t v=raw_value(i);memcpy(out+i,&v,8);}
    return 1;
}
static uint64_t step_u64(uint64_t v,uint32_t index){
    if(v+1==0)return 17;
    if(v-1==UINT64_MAX)return 19;
    if(v*2==0)return 23;
    uint64_t mix=((v&1)<<63)^(v>>35);
    return v*UINT64_C(18446744073709551557)+mix+index;
}
static int64_t step_i64(int64_t v){
    if(v==INT64_MIN)return INT64_MIN;
    if(v>=-100&&v<=100)return -v;
    if(v<INT64_MAX)return v+1;
    return v;
}
int32_t check_u64(const uint64_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i){
        uint64_t want=raw_value(i);
        for(unsigned pass=0;pass<3;++pass)want=step_u64(want,i);
        if(out[i]!=want)return 0;
    }
    return 1;
}
int32_t check_i64(const int64_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i){
        uint64_t raw=raw_value(i);int64_t want;memcpy(&want,&raw,8);
        for(unsigned pass=0;pass<3;++pass)want=step_i64(want);
        if(out[i]!=want)return 0;
    }
    return 1;
}
