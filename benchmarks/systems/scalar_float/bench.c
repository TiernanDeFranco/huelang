#include <stdint.h>
#include <stdio.h>
#include <math.h>
#include <string.h>
#include <windows.h>
extern float sqrt_scalar(float);
extern float sqrt_singleton(float);
typedef float (*Kernel)(float);
static __attribute__((noinline)) float c_sqrt(float x){return sqrtf(x);}
static volatile float sink;
static double time_it(Kernel volatile k,double hz){
    LARGE_INTEGER a,b;float sum=0.0f;
    QueryPerformanceCounter(&a);
    for(uint32_t i=0;i<4000000;i++){
        float v=(float)((i&1023u)+1);
        sum+=k(v);
    }
    QueryPerformanceCounter(&b);sink=sum;
    return (b.QuadPart-a.QuadPart)*1e9/(hz*4000000.0);
}
int32_t run_scalar_bench(void){
    uint32_t cases[]={0,0x80000000,0x3f800000,0x7f800000,0xff800000,0x7fc00001,1,0x00800000,0x7f7fffff,0xbf800000};
    for(unsigned i=0;i<sizeof(cases)/sizeof(cases[0]);i++){
        float x;memcpy(&x,&cases[i],sizeof(x));
        float p=sqrt_scalar(x),q=sqrt_singleton(x),r=c_sqrt(x);
        if(!(isnan(p)&&isnan(q)&&isnan(r)) && (memcmp(&p,&q,4)||memcmp(&p,&r,4)))return 1;
    }
    LARGE_INTEGER freq;QueryPerformanceFrequency(&freq);double hz=(double)freq.QuadPart;
    Kernel funcs[]={sqrt_scalar,sqrt_singleton,c_sqrt};
    for(int i=0;i<3;i++)time_it(funcs[i],hz);
    for(int i=0;i<7;i++){
        double timing[3];
        for(int j=0;j<3;j++){int op=(j+i)%3;timing[op]=time_it(funcs[op],hz);}
        printf("%.3f %.3f %.3f\n",timing[0],timing[1],timing[2]);
    }
    return 0;
}
