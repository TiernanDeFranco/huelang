/* Native C boundary controls for macOS. Inputs below are public known-answer
 * material, never production keys. The providers are compiled unchanged in
 * separate translation units; no crypto primitive is implemented here. */
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

#define CHECK(x) do {if(!(x)){fprintf(stderr,"mac crypto line %d: %s\n",__LINE__,#x);return 1;}}while(0)
uint8_t hue_crypto_random(uint8_t *,uint64_t);
void *hue_aes256_gcm_open(const uint8_t *,uint64_t);
void hue_aes256_gcm_close(void *);
uint8_t hue_aes256_gcm_seal(void *,uint32_t,uint32_t,uint32_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,uint8_t *,uint64_t);
uint8_t hue_aes256_gcm_open_message(void *,uint32_t,uint32_t,uint32_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,uint8_t *,uint64_t);
void *hue_crypto_sha512_begin(void);
void hue_crypto_hash_close(void *);
uint8_t hue_crypto_hash_update(void *,const uint8_t *,uint64_t);
uint8_t hue_crypto_hash_finish(void *,uint8_t *,uint64_t);
uint8_t hue_crypto_xchacha_seal(const uint8_t *,uint64_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,uint8_t *,uint64_t);
uint8_t hue_crypto_xchacha_open(const uint8_t *,uint64_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t,uint8_t *,uint64_t);
uint8_t hue_crypto_ed25519_public(const uint8_t *,uint64_t,uint8_t *,uint64_t);
uint8_t hue_crypto_ed25519_sign(const uint8_t *,uint64_t,const uint8_t *,uint64_t,uint8_t *,uint64_t);
uint8_t hue_crypto_ed25519_verify(const uint8_t *,uint64_t,const uint8_t *,uint64_t,const uint8_t *,uint64_t);

static int unchanged(const uint8_t *p,size_t n){
    for(size_t i=0;i<n;++i)if(p[i]!=0xa5)return 0;
    return 1;
}
static unsigned digit(char x){return (unsigned)(x>='a'?x-'a'+10:x-'0');}
static void decode(const char *hex,uint8_t *out,size_t n){
    for(size_t i=0;i<n;++i)out[i]=(uint8_t)(digit(hex[i*2])*16+digit(hex[i*2+1]));
}

static int system_random(void){
    /* Exercise the actual SecRandom provider across its 1 MiB chunk boundary.
     * Distinct successful outputs are a sanity check, not entropy certification. */
    const size_t n=1024u*1024u+17u;
    uint8_t *a=malloc(n+2),*b=malloc(n+2);CHECK(a&&b);
    memset(a,0xa5,n+2);memset(b,0xa5,n+2);
    CHECK(hue_crypto_random(NULL,0)==1&&hue_crypto_random(NULL,1)==0);
    CHECK(hue_crypto_random(a+1,n)==1&&hue_crypto_random(b+1,n)==1);
    CHECK(a[0]==0xa5&&a[n+1]==0xa5&&b[0]==0xa5&&b[n+1]==0xa5);
    CHECK(!unchanged(a+1,n)&&!unchanged(b+1,n)&&memcmp(a+1,b+1,n)!=0);
    free(a);free(b);return 0;
}
static int aes_unavailable(void){
    /* Current Mac C provider is explicitly unavailable. No private SDK SPI,
     * alternate cipher, fake key or fallback is allowed by this fixture. */
    uint8_t key[32]={0},plain[16]={0},cipher[32]={0},out[34];
    memset(out,0xa5,sizeof out);
    CHECK(hue_aes256_gcm_open(key,32)==NULL);
    CHECK(hue_aes256_gcm_seal(NULL,0,0,0,NULL,0,plain,sizeof plain,out+1,32)==0);
    CHECK(hue_aes256_gcm_open_message(NULL,0,0,0,NULL,0,cipher,sizeof cipher,out+1,16)==0);
    CHECK(unchanged(out,sizeof out));hue_aes256_gcm_close(NULL);return 0;
}
static int hash_boundaries(void){
    uint8_t out[66],expected[64];memset(out,0xa5,sizeof out);
    decode("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"
           "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",expected,64);
    const uint8_t abc[]={97,98,99};
    void*h=hue_crypto_sha512_begin();CHECK(h);
    CHECK(hue_crypto_hash_update(h,abc,1)&&hue_crypto_hash_update(h,abc+1,2));
    CHECK(!hue_crypto_hash_finish(h,out+1,63)&&unchanged(out,sizeof out));
    CHECK(hue_crypto_hash_finish(h,out+1,64)&&!memcmp(out+1,expected,64));
    CHECK(out[0]==0xa5&&out[65]==0xa5);
    memset(out,0xa5,sizeof out);
    CHECK(!hue_crypto_hash_finish(h,out+1,64)&&unchanged(out,sizeof out));
    CHECK(!hue_crypto_hash_update(h,abc,3));hue_crypto_hash_close(h);return 0;
}
static int xchacha_tamper(void){
    /* Existing independent PyNaCl-generated public case_5 oracle. */
    const uint8_t key[]={152,165,178,191,204,217,230,243,0,13,26,39,52,65,78,91,104,117,130,143,156,169,182,195,208,221,234,247,4,17,30,43};
    const uint8_t nonce[]={40,81,122,163,204,245,30,71,112,153,194,235,20,61,102,143,184,225,10,51,92,133,174,215};
    const uint8_t data[]={11,82,153,224,39,110,181,252,67,138,209,24,95,166,237,52,123};
    const uint8_t aad[]={5,22,39,56,73,90,107,124,141,158,175,192,209,226,243,4,21};
    const uint8_t expected[]={87,88,134,234,83,207,221,101,117,241,168,250,31,39,75,94,36,180,101,226,177,22,144,22,236,91,155,105,237,172,122,108,182};
    uint8_t seal[35],open[19],bad[33],wrong_key[32],wrong_nonce[24],wrong_aad[17];
    memset(seal,0xa5,sizeof seal);memset(open,0xa5,sizeof open);
    CHECK(hue_crypto_xchacha_seal(key,sizeof key,nonce,sizeof nonce,aad,sizeof aad,data,sizeof data,seal+1,33)==1);
    CHECK(seal[0]==0xa5&&seal[34]==0xa5&&!memcmp(seal+1,expected,33));
    CHECK(hue_crypto_xchacha_open(key,sizeof key,nonce,sizeof nonce,aad,sizeof aad,expected,33,open+1,17)==1);
    CHECK(open[0]==0xa5&&open[18]==0xa5&&!memcmp(open+1,data,17));
    for(unsigned i=0;i<33;++i){
        memcpy(bad,expected,33);bad[i]^=1;memset(open,0xa5,sizeof open);
        CHECK(!hue_crypto_xchacha_open(key,sizeof key,nonce,sizeof nonce,aad,sizeof aad,bad,33,open+1,17));
        CHECK(unchanged(open,sizeof open));
    }
    memcpy(wrong_key,key,sizeof key);wrong_key[0]^=1;
    memcpy(wrong_nonce,nonce,sizeof nonce);wrong_nonce[0]^=1;
    memcpy(wrong_aad,aad,sizeof aad);wrong_aad[0]^=1;
    CHECK(!hue_crypto_xchacha_open(wrong_key,32,nonce,24,aad,17,expected,33,open+1,17)&&unchanged(open,sizeof open));
    CHECK(!hue_crypto_xchacha_open(key,32,wrong_nonce,24,aad,17,expected,33,open+1,17)&&unchanged(open,sizeof open));
    CHECK(!hue_crypto_xchacha_open(key,32,nonce,24,wrong_aad,17,expected,33,open+1,17)&&unchanged(open,sizeof open));
    CHECK(!hue_crypto_xchacha_open(key,32,nonce,24,aad,17,expected,33,open+1,16)&&unchanged(open,sizeof open));
    memset(seal,0xa5,sizeof seal);
    CHECK(!hue_crypto_xchacha_seal(key,32,nonce,24,aad,17,data,17,seal+1,32)&&unchanged(seal,sizeof seal));
    return 0;
}
static int ed25519_tamper(void){
    /* RFC 8032 test 1, empty message. */
    uint8_t seed[32],public_key[32],sig[64],out[66],bad[64],msg=0;
    decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",seed,32);
    decode("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",public_key,32);
    decode("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555f"
           "b8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",sig,64);
    memset(out,0xa5,sizeof out);
    CHECK(hue_crypto_ed25519_public(seed,32,out+1,32)==1&&!memcmp(out+1,public_key,32));
    CHECK(out[0]==0xa5&&unchanged(out+33,33));
    memset(out,0xa5,sizeof out);
    CHECK(hue_crypto_ed25519_sign(seed,32,&msg,0,out+1,64)==1&&!memcmp(out+1,sig,64));
    CHECK(out[0]==0xa5&&out[65]==0xa5&&hue_crypto_ed25519_verify(public_key,32,&msg,0,sig,64)==1);
    for(unsigned i=0;i<64;++i){
        memcpy(bad,sig,64);bad[i]^=1;
        CHECK(!hue_crypto_ed25519_verify(public_key,32,&msg,0,bad,64));
    }
    CHECK(!hue_crypto_ed25519_verify(public_key,32,&msg,1,sig,64));
    memset(out,0xa5,sizeof out);
    CHECK(!hue_crypto_ed25519_sign(seed,31,&msg,0,out+1,64)&&unchanged(out,sizeof out));
    CHECK(!hue_crypto_ed25519_sign(seed,32,&msg,0,out+1,63)&&unchanged(out,sizeof out));
    return 0;
}
int main(void){
    CHECK(system_random()==0&&aes_unavailable()==0&&hash_boundaries()==0&&xchacha_tamper()==0&&ed25519_tamper()==0);
    puts("PASS macOS SecRandom multichunk, AES-GCM unavailable output unchanged, SHA-512 terminal guards, 33 XChaCha ciphertext/tag and 64 Ed25519 byte changes");
    return 0;
}
