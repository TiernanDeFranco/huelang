#include <stdint.h>
#include <stdio.h>
#include <windows.h>
typedef struct { uint32_t f0,f1,f2,f3,f4,f5,f6,f7,f8,f9,f10,f11,f12,f13,f14,f15,f16,f17,f18,f19,f20,f21,f22,f23,f24,f25,f26,f27,f28,f29,f30,f31,f32,f33,f34,f35,f36,f37,f38,f39,f40,f41,f42,f43,f44,f45,f46,f47,f48,f49,f50,f51,f52,f53,f54,f55,f56,f57,f58,f59,f60,f61,f62,f63; } State;
extern uint32_t capture_mutable(State*,uint32_t);
int32_t bench(void){State s={0}; uint64_t total=0,expected=7; LARGE_INTEGER a,b,f;const unsigned n=5000000;QueryPerformanceFrequency(&f);QueryPerformanceCounter(&a);for(uint32_t i=0;i<n;i++)total+=capture_mutable(&s,i);QueryPerformanceCounter(&b);for(uint32_t i=1;i<n;i++)expected+=(i^123456789u^((i&1)==0?7u:0u));printf("%.4f\n",(double)(b.QuadPart-a.QuadPart)*1000000000.0/(double)f.QuadPart/n);return total==expected ? 0:1;}
