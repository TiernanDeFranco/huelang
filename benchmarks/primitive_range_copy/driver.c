#include <stdint.h>
#include <stdio.h>
#include <windows.h>
typedef struct { uint32_t data[4096]; } State;
extern int32_t move_range(State*,uint64_t,uint64_t,uint64_t);
int32_t bench(void){
    State s; for(uint32_t i=0;i<4096;i++)s.data[i]=i*7u+3u;
    if(move_range(&s,0,4096,1)!=0 || move_range(&s,4096,4096,0)!=1)return 1;
    for(uint32_t i=0;i<4096;i++)if(s.data[i]!=i*7u+3u)return 2;
    const unsigned pairs=100000; uint64_t ok=0;
    LARGE_INTEGER a,b,f; QueryPerformanceFrequency(&f);QueryPerformanceCounter(&a);
    for(unsigned i=0;i<pairs;i++){ok+=move_range(&s,0,1,4095);ok+=move_range(&s,1,0,4095);}
    QueryPerformanceCounter(&b);
    if(ok!=pairs*2u)return 3;
    for(uint32_t i=0;i<4096;i++)if(s.data[i]!=(i==4095?4094:i)*7u+3u)return 4;
    printf("%.4f\n",(double)(b.QuadPart-a.QuadPart)*1e9/(double)f.QuadPart/(pairs*2u));return 0;
}
