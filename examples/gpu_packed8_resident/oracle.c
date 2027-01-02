/* Independent exhaustive byte oracle; not a production compute fallback. */
#include <stdint.h>
#include <string.h>
int32_t fill_u8(uint8_t *out,uint64_t n){
    if(n!=257)return 0;
    for(uint32_t i=0;i<256;++i)out[i]=(uint8_t)i;
    out[256]=123;return 1;
}
int32_t fill_i8(int8_t *out,uint64_t n){
    if(n!=257)return 0;
    for(uint32_t i=0;i<256;++i){uint8_t v=(uint8_t)i;memcpy(out+i,&v,1);}
    out[256]=-123;return 1;
}
static uint8_t step_u8(uint8_t v,uint32_t index){
    if((uint8_t)(v+1u)==0)return 17;
    if((uint8_t)(v-1u)==255)return 19;
    if((uint8_t)(v*2u)==0)return 23;
    uint32_t mix=((v&1u)<<7)^(v>>5);
    return (uint8_t)(v*251u+mix+(v>>(v&7u))+(index&255u));
}
static int8_t step_i8(int8_t v){
    if(v==INT8_MIN)return INT8_MIN;
    if(v>=-10&&v<=10)return (int8_t)(v*-2);
    if(v<INT8_MAX)return (int8_t)(v+1);
    return v;
}
int32_t check_partial(const uint8_t *out,uint64_t n,uint32_t count){
    if(n!=257||count>257)return 0;
    for(uint32_t i=0;i<n;i++){
        uint8_t want=i<count?step_u8(i==256?123:(uint8_t)i,i):99;
        if(out[i]!=want)return 0;
    }
    return 1;
}
int32_t check_u8(const uint8_t *out,uint64_t n){
    if(n!=257)return 0;
    for(uint32_t i=0;i<n;++i){
        uint8_t want=i==256?123:(uint8_t)i;
        for(unsigned pass=0;pass<3;++pass)want=step_u8(want,i);
        if(out[i]!=want)return 0;
    }
    return 1;
}
int32_t check_i8(const int8_t *out,uint64_t n){
    if(n!=257)return 0;
    for(uint32_t i=0;i<n;++i){
        int8_t want=-123;if(i!=256){uint8_t v=(uint8_t)i;memcpy(&want,&v,1);}
        for(unsigned pass=0;pass<3;++pass)want=step_i8(want);
        if(out[i]!=want)return 0;
    }
    return 1;
}
