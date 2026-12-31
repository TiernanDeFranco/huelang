/* Compiled separately from the compiler-generated program. The test command
 * renames only that program's allocation and entry symbols. This never
 * overrides process/system malloc, realloc or free. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int hue_test_program_main(void);
static unsigned requests,releases,relocations,refuse;
static size_t length;
static uint8_t*base;
static uint8_t*payload;
static void check_guard(void){
    assert(base&&payload==base+16&&((uintptr_t)payload%16)==0);
    for(unsigned i=0;i<16;++i){assert(base[i]==0xA5);assert(payload[length+i]==0x5A);}
}
static uint8_t*new_block(size_t n){
    uint8_t*b=malloc(n+32);assert(b&&((uintptr_t)b%16)==0);
    memset(b,0xA5,16);memset(b+16,0xCC,n);memset(b+n+16,0x5A,16);return b;
}
void *hue_test_malloc(size_t n){
    assert(++requests==1&&n==16&&!base);
    if(refuse==requests)return NULL;
    base=new_block(n);payload=base+16;length=n;return payload;
}
void *hue_test_realloc(void*old,size_t n){
    ++requests;assert((requests==2&&n==64&&!old&&!base)||(requests==3&&n==128&&old==payload&&length==64));
    if(old)check_guard();
    if(refuse==requests)return NULL;
    uint8_t*next=new_block(n);assert(next!=base);
    if(old){
        memcpy(next+16,payload,length);memset(payload,0xDE,length);
        free(base);++relocations;
    }
    base=next;payload=base+16;length=n;return payload;
}
void hue_test_free(void*pointer){
    assert(pointer==payload&&base);check_guard();++releases;
    free(base);base=payload=NULL;length=0;
}
int main(int argc,char**argv){
    assert(argc==2);refuse=(unsigned)atoi(argv[1]);assert(refuse<=3);
    int status=hue_test_program_main();assert(!base&&!payload&&!length);
    // Exact requested logical sizes, complete destruction, no hidden Refuse
    // allocation, no live pointers, and an actual moving realloc on success.
    const int statuses[]={0,20,30,40};const unsigned expected_requests[]={3,1,2,3};
    const unsigned expected_releases[]={2,0,1,2},expected_moves[]={1,0,0,0};
    assert(status==statuses[refuse]&&requests==expected_requests[refuse]&&releases==expected_releases[refuse]&&relocations==expected_moves[refuse]);
    printf("PASS heap scenario=%u requests=%u releases=%u relocations=%u, 16-byte alignment, guards, no live allocations\n",refuse,requests,releases,relocations);return 0;
}
