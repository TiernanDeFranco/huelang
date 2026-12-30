#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <windows.h>
extern uint32_t hue_helper(uint32_t);
extern uint32_t hue_aggregate(uint32_t);
static uint32_t c_helper(uint32_t seed) {
    for(uint32_t i=0;i<64;i++)
        seed=((seed&65535u)<<7)^(seed>>9)^(i^31337u);
    return seed;
}
typedef struct { uint32_t words[64]; } Packet;
static inline __attribute__((always_inline)) Packet c_make(uint32_t seed) {
    Packet p;
    for(uint32_t i=0;i<64;i++) p.words[i]=seed^((i*3571u+177u)&65535u);
    return p;
}
static inline __attribute__((always_inline)) uint32_t c_checksum(Packet p,uint32_t mask) {
    return p.words[5]^p.words[31]^p.words[63]^mask;
}
static uint32_t c_aggregate(uint32_t seed) {
    return c_checksum(c_make(seed),seed&63u);
}
static uint32_t reference(uint32_t seed) {
    return (seed^((5u*3571u+177u)&65535u))^
           (seed^((31u*3571u+177u)&65535u))^
           (seed^((63u*3571u+177u)&65535u))^(seed&63u);
}
typedef uint32_t (*Kernel)(uint32_t);
static double timing(Kernel volatile fn,uint32_t seed,uint32_t iters,double hz,uint32_t *out) {
    LARGE_INTEGER a,b; QueryPerformanceCounter(&a);
    for(uint32_t i=0;i<iters;i++) seed=fn(seed^i);
    QueryPerformanceCounter(&b); *out=seed;
    return (b.QuadPart-a.QuadPart)*1e9/(hz*iters);
}
int32_t compare_calls(void) {
    LARGE_INTEGER freq; QueryPerformanceFrequency(&freq);
    for(uint32_t i=0;i<4096;i++) {
        uint32_t seed=i*31337u+7u;
        if(hue_helper(seed)!=c_helper(seed)||hue_aggregate(seed)!=reference(seed)||
            c_aggregate(seed)!=reference(seed)) return 1;
    }
    puts("case,sample,hue_ns,c_ns");
    for(int s=-1;s<9;s++) {
        uint32_t h[2],a[2]; double ht[2],at[2];
        for(int slot=0;slot<2;slot++) {
            int arm=slot^((s+1)&1);
            ht[arm]=timing(arm?c_helper:hue_helper,123456789u+s,200000,(double)freq.QuadPart,&h[arm]);
            at[arm]=timing(arm?c_aggregate:hue_aggregate,987654321u+s,500000,(double)freq.QuadPart,&a[arm]);
        }
        if(h[0]!=h[1]||a[0]!=a[1]) return 2;
        if(s>=0) {
            printf("helper64,%d,%.3f,%.3f\n",s,ht[0],ht[1]);
            printf("aggregate64,%d,%.3f,%.3f\n",s,at[0],at[1]);
        }
    }
    return 0;
}
