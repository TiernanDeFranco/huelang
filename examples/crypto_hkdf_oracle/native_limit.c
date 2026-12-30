#include <assert.h>
#include <stdint.h>
#include <string.h>
#include "../../std/src/crypto/hash.c"
#include "max_vectors.h"
int main(void){
    uint8_t out[8163],digest[32],prk[32];
    static const uint8_t info[]="context";
    assert(hue_crypto_hmac_sha256((const uint8_t*)"salt",4,(const uint8_t*)"secret",6,prk,32));
    assert(memcmp(prk,expected_prk,32)==0);
    for(size_t n=8159;n<=8160;++n){
        memset(out,0xA5,sizeof out);
        assert(hue_crypto_hkdf_expand_sha256(prk,32,info,7,out+1,n)==1);
        assert(out[0]==0xA5 && out[n+1]==0xA5);
        assert(hue_crypto_sha256(out+1,n,digest,32)==1);
        assert(memcmp(digest,n==8160?digest_8160:digest_8159,32)==0);
    }
    memset(out,0xA5,sizeof out);
    assert(hue_crypto_hkdf_expand_sha256(prk,32,info,7,out+1,8161)==0);
    for(size_t i=0;i<sizeof out;++i)assert(out[i]==0xA5);
    assert(hue_crypto_hkdf_expand_sha256(prk,31,info,7,out+1,16)==0);
    assert(hue_crypto_hkdf_expand_sha256(prk,32,NULL,1,out+1,16)==0);
    assert(hue_crypto_hkdf_expand_sha256(prk,32,NULL,0,NULL,0)==1);
    for(size_t i=0;i<sizeof out;++i)assert(out[i]==0xA5);
    return 0;
}
