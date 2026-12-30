#include <stdint.h>
#include <stdio.h>
#include <windows.h>
typedef struct { uint32_t data[256]; } State;
extern uint32_t capture_sparse(State*,uint32_t);
int32_t bench(void){State s={0}; uint64_t total=0; LARGE_INTEGER a,b,f;const unsigned n=5000000;QueryPerformanceFrequency(&f);QueryPerformanceCounter(&a);for(uint32_t i=0;i<n;i++)total+=capture_sparse(&s,i);QueryPerformanceCounter(&b);printf("%.4f\n",(double)(b.QuadPart-a.QuadPart)*1000000000.0/(double)f.QuadPart/n);return total==(uint64_t)(n-1)*123456789u ? 0:1;}
