#include <stdint.h>
#include <stdio.h>
#include <windows.h>
typedef struct { uint32_t data[256]; } State;
extern uint32_t capture_mutable(State*,uint32_t);
int32_t bench(void){State s={0}; uint64_t total=0,expected=7; LARGE_INTEGER a,b,f;const unsigned n=5000000;QueryPerformanceFrequency(&f);QueryPerformanceCounter(&a);for(uint32_t i=0;i<n;i++)total+=capture_mutable(&s,i);QueryPerformanceCounter(&b);for(uint32_t i=1;i<n;i++)expected+=(i^123456789u^((i&1)==0?7u:0u));printf("%.4f\n",(double)(b.QuadPart-a.QuadPart)*1000000000.0/(double)f.QuadPart/n);return total==expected ? 0:1;}
