#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
typedef struct { uint32_t values[4096]; } Frame;
extern uint32_t hue_scalar(uint32_t);
extern int32_t hue_frame(Frame *,uint32_t);
typedef uint32_t (*Scalar)(uint32_t);
typedef int32_t (*Update)(Frame *,uint32_t);
static uint32_t c_scalar(uint32_t v) {
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 7001u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 11100u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 15199u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 19298u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 23397u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 27496u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 31595u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 35694u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 39793u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 43892u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 47991u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 52090u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 56189u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 60288u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 64387u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 2950u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 7049u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 11148u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 15247u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 19346u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 23445u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 27544u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 31643u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 35742u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 39841u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 43940u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 48039u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 52138u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 56237u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 60336u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 64435u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 2998u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 7097u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 11196u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 15295u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 19394u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 23493u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 27592u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 31691u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 35790u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 39889u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 43988u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 48087u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 52186u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 56285u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 60384u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 64483u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 3046u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 7145u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 11244u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 15343u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 19442u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 23541u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 27640u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 31739u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 35838u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 39937u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 44036u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 48135u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 52234u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 56333u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 60432u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 64531u;
    v = ((v & 65535u) << 7) ^ (v >> 9) ^ 3094u;
    return v;
}
static int32_t c_frame(Frame *f, uint32_t mask) {
    for (size_t i=0;i<4096;i++) f->values[i] ^= mask;
    return 0;
}
static double scalartime(Scalar volatile fn, uint32_t seed, double hz, uint32_t *result) {
    LARGE_INTEGER a,b;
    QueryPerformanceCounter(&a);
    for (size_t i=0;i<1500000;i++) seed=fn(seed);
    QueryPerformanceCounter(&b);
    *result=seed;
    return (b.QuadPart-a.QuadPart)*1e9/(hz*1500000);
}
static double frametime(Update volatile fn, double hz, Frame *f) {
    LARGE_INTEGER a,b;
    for (size_t i=0;i<4096;i++) f->values[i]=(uint32_t)i*137u+19u;
    QueryPerformanceCounter(&a);
    for (uint32_t i=0;i<100001;i++) {
        if (fn(f,(i*1031u)^0xcafebabeu)) return -1;
    }
    QueryPerformanceCounter(&b);
    return (b.QuadPart-a.QuadPart)*1e9/(hz*100001);
}
int32_t compare_kernels(void) {
    LARGE_INTEGER frequency; QueryPerformanceFrequency(&frequency);
    double hz=(double)frequency.QuadPart;
    for (uint32_t i=0;i<4096;i++) {
        if (c_scalar(i*31337u) != hue_scalar(i*31337u)) return 10;
    }
    puts("case,sample,hue_ns,c_ns");
    for(int s=-1;s<9;s++) {
        uint32_t check[2]; Frame frame[2]; double t[2],u[2];
        for(int slot=0;slot<2;slot++) {
            int arm=slot^((s+1)&1);
            t[arm]=scalartime(arm?c_scalar:hue_scalar,123456789u+s,hz,&check[arm]);
            u[arm]=frametime(arm?c_frame:hue_frame,hz,&frame[arm]);
        }
        if (check[0]!=check[1] || memcmp(&frame[0],&frame[1],sizeof(Frame)) || u[0]<=0 || u[1]<=0) return 11;
        if (s>=0) {printf("scalar64,%d,%.3f,%.3f\n",s,t[0],t[1]); printf("frame4096,%d,%.3f,%.3f\n",s,u[0],u[1]);}
    }
    return 0;
}
