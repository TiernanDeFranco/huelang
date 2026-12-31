/* Observe only the generated program's typed slot allocation calls, then
 * delegate unmodified to the compiler's real static-pool runtime. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
int hue_test_program_main(void);
void *hue_c_slot_alloc(uint64_t,uint64_t,uint64_t,uint64_t);
void hue_c_slot_release(void*);
static void *live[8];static unsigned requests,releases,count,aligned,refusals;
void *hue_test_slot_alloc(uint64_t pool,uint64_t kind,uint64_t bytes,uint64_t alignment){
    ++requests;void *p=hue_c_slot_alloc(pool,kind,bytes,alignment);
    assert(bytes<=64&&alignment<=16&&alignment);
    if(p){assert((uintptr_t)p%alignment==0&&count<8);for(unsigned i=0;i<count;++i)assert(live[i]!=p);live[count++]=p;if(alignment==16)++aligned;}
    else ++refusals;
    return p;
}
void hue_test_slot_release(void*p){
    unsigned i=0;while(i<count&&live[i]!=p)++i;assert(i<count);
    live[i]=live[--count];++releases;hue_c_slot_release(p);
}
int main(void){
    int result=hue_test_program_main();assert(!result&&requests==4&&releases==3&&refusals==1&&aligned==1&&count==0);
    printf("PASS custom slot requests=%u releases=%u refusals=%u aligned16=%u no live slots\n",requests,releases,refusals,aligned);return 0;
}
