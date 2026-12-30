/* Fault-inject allocation at the actual provider boundary, not in Hue. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static size_t size_of_work;
static unsigned allocations, releases, invalid_wipe;
static int force_fail;
static void *work_alloc(size_t size) {
    ++allocations;
    if(force_fail)return NULL;
    void *p=malloc(size);
    if(p){size_of_work=size;memset(p,0x96,size);}
    return p;
}
static void work_release(void *p) {
    ++releases;
    const uint8_t *b=p;
    for(size_t i=0;i<size_of_work;++i) if(b[i]!=0){++invalid_wipe;break;}
    free(p);
}
#define malloc work_alloc
#define free work_release
#include "../../std/src/crypto/portable.c"
#undef malloc
#undef free
static int guard(const uint8_t *out,size_t n) {
    for(size_t i=0;i<n;++i)if(out[i]!=0xa5)return 0;
    return 1;
}
int main(void){
    const uint8_t password[3]={1,0,2},salt[16]={0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15};
    uint8_t out[34];memset(out,0xa5,sizeof out);
    force_fail=1;
    if(hue_crypto_argon2id(password,3,salt,16,33,2,2,out+1,32)||!guard(out,sizeof out)||allocations!=1||releases)return 1;
    force_fail=0;
    if(!hue_crypto_argon2id(password,3,salt,16,33,2,2,out+1,32)||allocations!=2||releases!=1||invalid_wipe||size_of_work!=33*1024||out[0]!=0xa5||out[33]!=0xa5)return 2;
    memset(out,0xa5,sizeof out);
    if(hue_crypto_argon2id(password,UINT64_C(4294967296),salt,16,32,1,1,out+1,32)||
       hue_crypto_argon2id(password,3,salt,UINT64_C(4294967296),32,1,1,out+1,32)||
       hue_crypto_argon2id(password,3,salt,16,UINT32_MAX,1,1,out+1,32)||
       hue_crypto_argon2id(password,3,salt,16,32,UINT32_MAX,1,out+1,32)||
       hue_crypto_argon2id(password,3,salt,16,32,1,UINT32_MAX,out+1,32)||
       hue_crypto_argon2id(NULL,3,salt,16,32,1,1,out+1,32)||!guard(out,sizeof out)||allocations!=2||releases!=1)return 3;
    puts("Allocation failure preserved output; all 33792 work bytes wiped before free; invalid dimensions allocated nothing.");
    return 0;
}
