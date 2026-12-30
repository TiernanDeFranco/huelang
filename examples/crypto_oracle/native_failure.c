/* Deterministic fault injection tests the production wrapper, not OS entropy. */
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
static unsigned call_count, fail_at;
static int random_chunk(uint8_t *out,size_t n) {
    ++call_count;
    memset(out,(int)(17+call_count),n);
    return call_count!=fail_at;
}
#define HUE_CRYPTO_RANDOM_TEST
#define HUE_CRYPTO_RANDOM_CHUNK 4u
#include "../../std/src/crypto/random.c"
#include "../../std/src/crypto/hash.c"

static void random_failure_test(void) {
    uint8_t storage[15];uint8_t *out=storage+1;
    for(unsigned fail=1;fail<=3;++fail) {
        memset(storage,0xA5,sizeof storage);
        call_count=0;fail_at=fail;
        assert(hue_crypto_random(out,12)==0 && call_count==fail);
        assert(storage[0]==0xA5 && storage[13]==0xA5 && storage[14]==0xA5);
        for(unsigned i=0;i<12;++i)assert(out[i]==0);
    }
    memset(storage,0xA5,sizeof storage);
    call_count=0;fail_at=0;
    assert(hue_crypto_random(NULL,0)==1 && call_count==0);
    assert(hue_crypto_random(NULL,1)==0 && call_count==0);
    assert(hue_crypto_random(out,9)==1 && call_count==3);
    for(unsigned i=0;i<9;++i)assert(out[i]==18+i/4);
    assert(storage[0]==0xA5 && storage[10]==0xA5);
}
static void hash_refusal_test(void) {
    uint8_t out[34], key=0;
    memset(out,0xA5,sizeof out);
    assert(hue_crypto_sha256(NULL,1,out+1,32)==0);
    assert(hue_crypto_sha256(NULL,0,out+1,31)==0);
    assert(hue_crypto_verify_hmac_sha256(&key,1,NULL,0,out+1,31)==-1);
#if defined(_WIN32)
    /* The provider refuses oversized HMAC keys before reading any key bytes. */
    assert(hue_crypto_hmac_sha256(&key,UINT64_MAX,NULL,0,out+1,32)==0);
#endif
    for(unsigned i=0;i<sizeof out;++i)assert(out[i]==0xA5);
    assert(hue_crypto_sha256(NULL,0,out+1,32)==1);
    assert(out[0]==0xA5&&out[33]==0xA5);
}
int main(void){random_failure_test();hash_refusal_test();return 0;}
