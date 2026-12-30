#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#include <stdio.h>
#ifndef HUE_TEST_QUICK
#include <windows.h>
#endif
#define N 4100
#define COUNT 4096
#define STEPS 16000

typedef struct { float values[N]; } Frame32;
typedef int32_t (*Map32)(Frame32 *,size_t,size_t,float);

extern int32_t probe_add32(Frame32 *,size_t,size_t,float);
static int32_t c_add32(Frame32 *p,size_t start,size_t end,float factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] + factor;
    return 7;
}

extern int32_t probe_sub32(Frame32 *,size_t,size_t,float);
static int32_t c_sub32(Frame32 *p,size_t start,size_t end,float factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] - factor;
    return 7;
}

extern int32_t probe_mul32(Frame32 *,size_t,size_t,float);
static int32_t c_mul32(Frame32 *p,size_t start,size_t end,float factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] * factor;
    return 7;
}

extern int32_t probe_reverse32(Frame32 *,size_t,size_t,float);
static int32_t c_reverse32(Frame32 *p,size_t start,size_t end,float factor) {
    for(size_t i=start;i<end;i++) p->values[i]=factor-p->values[i];
    return 7;
}
static Frame32 state32[2];
static int validate32(void) {
    const float data[]={0.0,-0.0,1.25,-3.5,INFINITY,-INFINITY,NAN,0x1p-149f};
    const float factors[]={0.0,-0.0,1.25,-1.0,INFINITY,NAN};
    Map32 hue[]={probe_add32,probe_sub32,probe_mul32,probe_reverse32};
    Map32 ref[]={c_add32,c_sub32,c_mul32,c_reverse32};
    for(size_t op=0;op<4;op++) for(size_t n=0;n<=65;n++) for(size_t start=0;start<=3;start++) for(size_t k=0;k<6;k++) {
        for(size_t i=0;i<70;i++) state32[0].values[i]=data[(i+k)%8];
        memcpy(&state32[1],&state32[0],sizeof(Frame32));
        if(hue[op](&state32[0],start,start+n,factors[k])!=7 || ref[op](&state32[1],start,start+n,factors[k])!=7) return 0;
        for(size_t i=0;i<N;i++) {
            float a=state32[0].values[i],z=state32[1].values[i];
            if(memcmp(&a,&z,sizeof(a)) && !(i>=start && i<start+n && isnan(a) && isnan(z))) return 0;
        }
    }
    return 1;
}
#ifndef HUE_TEST_QUICK
static double time32(Map32 volatile fn, Frame32 *p,double hz) {
    LARGE_INTEGER a,z; QueryPerformanceCounter(&a);
    for(int i=0;i<STEPS;i++) if(fn(p,1,COUNT+1,(float)-1.0)!=7) return -1;
    QueryPerformanceCounter(&z); return (z.QuadPart-a.QuadPart)*1e9/(hz*STEPS);
}
#endif

typedef struct { double values[N]; } Frame64;
typedef int32_t (*Map64)(Frame64 *,size_t,size_t,double);

extern int32_t probe_add64(Frame64 *,size_t,size_t,double);
static int32_t c_add64(Frame64 *p,size_t start,size_t end,double factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] + factor;
    return 7;
}

extern int32_t probe_sub64(Frame64 *,size_t,size_t,double);
static int32_t c_sub64(Frame64 *p,size_t start,size_t end,double factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] - factor;
    return 7;
}

extern int32_t probe_mul64(Frame64 *,size_t,size_t,double);
static int32_t c_mul64(Frame64 *p,size_t start,size_t end,double factor) {
    for(size_t i=start;i<end;i++) p->values[i]=p->values[i] * factor;
    return 7;
}

static Frame64 state64[2];
static int validate64(void) {
    const double data[]={0.0,-0.0,1.25,-3.5,INFINITY,-INFINITY,NAN,0x1p-1074};
    const double factors[]={0.0,-0.0,1.25,-1.0,INFINITY,NAN};
    Map64 hue[]={probe_add64,probe_sub64,probe_mul64};
    Map64 ref[]={c_add64,c_sub64,c_mul64};
    for(size_t op=0;op<3;op++) for(size_t n=0;n<=65;n++) for(size_t start=0;start<=3;start++) for(size_t k=0;k<6;k++) {
        for(size_t i=0;i<70;i++) state64[0].values[i]=data[(i+k)%8];
        memcpy(&state64[1],&state64[0],sizeof(Frame64));
        if(hue[op](&state64[0],start,start+n,factors[k])!=7 || ref[op](&state64[1],start,start+n,factors[k])!=7) return 0;
        for(size_t i=0;i<N;i++) {
            double a=state64[0].values[i],z=state64[1].values[i];
            if(memcmp(&a,&z,sizeof(a)) && !(i>=start && i<start+n && isnan(a) && isnan(z))) return 0;
        }
    }
    return 1;
}
#ifndef HUE_TEST_QUICK
static double time64(Map64 volatile fn, Frame64 *p,double hz) {
    LARGE_INTEGER a,z; QueryPerformanceCounter(&a);
    for(int i=0;i<STEPS;i++) if(fn(p,1,COUNT+1,(double)-1.0)!=7) return -1;
    QueryPerformanceCounter(&z); return (z.QuadPart-a.QuadPart)*1e9/(hz*STEPS);
}
#endif

int32_t compare_maps(void) {
    if(!validate32() || !validate64()) return 1;
#ifndef HUE_TEST_QUICK
    LARGE_INTEGER freq; QueryPerformanceFrequency(&freq);
    puts("case,sample,hue_ns,c_ns");
    for(int sample=-1;sample<9;sample++) {
        for(size_t i=0;i<N;i++) {
            state32[0].values[i]=state32[1].values[i]=(float)i*0.25f;
            state64[0].values[i]=state64[1].values[i]=(double)i*0.25;
        }
        Map32 f32[]={probe_mul32,c_mul32}; Map64 f64[]={probe_mul64,c_mul64};
        double ns32[2],ns64[2];
        for(int slot=0;slot<2;slot++) {
            int arm=slot^((sample+1)&1);
            ns32[arm]=time32(f32[arm],&state32[arm],(double)freq.QuadPart);
            ns64[arm]=time64(f64[arm],&state64[arm],(double)freq.QuadPart);
        }
        if(memcmp(&state32[0],&state32[1],sizeof(Frame32)) || memcmp(&state64[0],&state64[1],sizeof(Frame64))) return 2;
        if(sample>=0) {
            printf("scale32,%d,%.3f,%.3f\n",sample,ns32[0],ns32[1]);
            printf("scale64,%d,%.3f,%.3f\n",sample,ns64[0],ns64[1]);
        }
    }
#endif
    return 0;
}
