#include <stdint.h>
#include <stdio.h>
#include <windows.h>
extern uint32_t lookup(uint32_t);
int32_t bench(void){
    const uint32_t n=1000000;uint64_t total=0,expected=0;LARGE_INTEGER a,b,f;
    QueryPerformanceFrequency(&f);QueryPerformanceCounter(&a);
    for(uint32_t i=0;i<n;i++)total+=lookup(i);
    QueryPerformanceCounter(&b);
    for(uint32_t i=0;i<n;i++){uint32_t j=i&127u;expected+=(j*2654435761u)^0x19283746u^(j&31u)^(j+((i&1u)?20u:10u));}
    printf("%.4f\n",(double)(b.QuadPart-a.QuadPart)*1000000000.0/(double)f.QuadPart/n);
    return total==expected?0:1;
}
