/* Independent exhaustive oracle for the fixture only, never used to compute
 * production GPU output. Covers all 65536 raw words plus an odd tail. */
#include <stdint.h>
#include <string.h>
int32_t fill_u16(uint16_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<65536;++i)out[i]=(uint16_t)i;
    out[65536]=12345;return 1;
}
int32_t fill_i16(int16_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<65536;++i){
        uint16_t v=(uint16_t)i;memcpy(out+i,&v,2);
    }
    out[65536]=-12345;return 1;
}
static uint16_t step_u16(uint16_t v){
    if((uint16_t)(v+1u)==0u)return 17;
    if((uint16_t)(v-1u)==65535u)return 19;
    if((uint16_t)((uint32_t)v*2u)==0u)return 23;
    return (uint16_t)((uint32_t)v*65535u+7u);
}
static int16_t step_i16(int16_t v){
    if(v>=-100&&v<=100)return (int16_t)(-v);
    if(v<32767)return (int16_t)(v+1);
    return v;
}
int32_t check_u16(const uint16_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i){
        uint16_t want=i==65536?12345:(uint16_t)i;
        for(unsigned pass=0;pass<3;++pass)want=step_u16(want);
        if(out[i]!=want)return 0;
    }
    return 1;
}
int32_t check_i16(const int16_t *out,uint64_t n){
    if(n!=65537)return 0;
    for(uint32_t i=0;i<n;++i){
        int16_t want=-12345;
        if(i!=65536){uint16_t v=(uint16_t)i;memcpy(&want,&v,2);}
        for(unsigned pass=0;pass<3;++pass)want=step_i16(want);
        if(out[i]!=want)return 0;
    }
    return 1;
}
