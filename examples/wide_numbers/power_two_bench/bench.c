#include <windows.h>
#include <stdint.h>
#include <stdio.h>
extern uint64_t divide_power(uint64_t,uint64_t);
int32_t measure(void){
    LARGE_INTEGER freq,a,b; QueryPerformanceFrequency(&freq);
    const unsigned count=1000000;
    uint64_t seed=UINT64_C(183453288331),sum=0,expected=0;
    QueryPerformanceCounter(&a);
    for(unsigned i=0;i<count;i++){
        seed=seed*UINT64_C(6364136223846793005)+UINT64_C(1442695040888963407);
        uint64_t hi=seed,lo=seed*UINT64_C(1000000007);
        sum+=divide_power(hi,lo);
    }
    QueryPerformanceCounter(&b);
    seed=UINT64_C(183453288331);
    for(unsigned i=0;i<count;i++){
        seed=seed*UINT64_C(6364136223846793005)+UINT64_C(1442695040888963407);
        expected+=(seed>>1)^(seed*UINT64_C(1000000007));
    }
    printf("%.3f ns/call checksum=%llu\n",(double)(b.QuadPart-a.QuadPart)*1e9/(double)freq.QuadPart/count,(unsigned long long)sum);
    return sum!=expected;
}
