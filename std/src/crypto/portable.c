/* Private C provider namespace; unmodified release source. */
#include "vendor/monocypher-4.0.3/hue_prefix.h"
#include "vendor/monocypher-4.0.3/monocypher.c"
#include <stdint.h>
#include <stddef.h>
#include <string.h>

static const uint8_t empty=0;

uint8_t hue_crypto_blake2b(const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    if(!out||cap<1||cap>64||n>SIZE_MAX||(n&&!data))return 0;
    uint8_t scratch[64]={0};
    crypto_blake2b(scratch,(size_t)cap,n?data:&empty,(size_t)n);
    memcpy(out,scratch,(size_t)cap);
    crypto_wipe(scratch,sizeof scratch);
    return 1;
}
uint8_t hue_crypto_blake2b_keyed(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    if(!key||!key_n||key_n>64||!out||cap<1||cap>64||n>SIZE_MAX||(n&&!data))return 0;
    uint8_t scratch[64]={0};
    crypto_blake2b_keyed(scratch,(size_t)cap,key,(size_t)key_n,n?data:&empty,(size_t)n);
    memcpy(out,scratch,(size_t)cap);
    crypto_wipe(scratch,sizeof scratch);
    return 1;
}
uint8_t hue_crypto_x25519_public(const uint8_t *secret,uint64_t sn,uint8_t *out,uint64_t cap) {
    if(sn!=32||cap!=32||!secret||!out)return 0;
    uint8_t scratch[32];
    crypto_x25519_public_key(scratch,secret);
    memcpy(out,scratch,sizeof scratch);
    crypto_wipe(scratch,sizeof scratch);
    return 1;
}
uint8_t hue_crypto_x25519_shared(const uint8_t *secret,uint64_t sn,const uint8_t *peer,uint64_t pn,uint8_t *out,uint64_t cap) {
    if(sn!=32||pn!=32||cap!=32||!secret||!peer||!out)return 0;
    uint8_t scratch[32];
    static const uint8_t zero[32]={0};
    crypto_x25519(scratch,secret,peer);
    /* All-zero agreement is an invalid peer result; never publish it.
       This comparison's final accept/reject result is intentionally public. */
    const int ok=crypto_verify32(scratch,zero)!=0;
    if(ok)memcpy(out,scratch,sizeof scratch);
    crypto_wipe(scratch,sizeof scratch);
    return (uint8_t)ok;
}

/* XChaCha20-Poly1305 IETF-compatible wire format, full trailing tag.
   Conservative 32-bit ChaCha block-counter limit, including block zero. */
#define HUE_XCHACHA_MAX_BYTES (UINT64_C(4294967295)*64)
uint8_t hue_crypto_xchacha_seal(const uint8_t *key,uint64_t kn,const uint8_t *nonce,uint64_t nn,
    const uint8_t *aad,uint64_t an,const uint8_t *plain,uint64_t n,uint8_t *out,uint64_t cap) {
    if(kn!=32||nn!=24||!key||!nonce||an>SIZE_MAX||n>SIZE_MAX||n>HUE_XCHACHA_MAX_BYTES||
       cap>SIZE_MAX||cap<16||cap-16!=n||!out||(an&&!aad)||(n&&!plain))return 0;
    crypto_aead_lock(out,out+(size_t)n,key,nonce,an?aad:&empty,(size_t)an,n?plain:&empty,(size_t)n);
    return 1;
}
uint8_t hue_crypto_xchacha_open(const uint8_t *key,uint64_t kn,const uint8_t *nonce,uint64_t nn,
    const uint8_t *aad,uint64_t an,const uint8_t *cipher,uint64_t n,uint8_t *out,uint64_t cap) {
    if(kn!=32||nn!=24||!key||!nonce||an>SIZE_MAX||n>SIZE_MAX||n<16||n-16!=cap||
       cap>HUE_XCHACHA_MAX_BYTES||!cipher||(an&&!aad)||(cap&&!out))return 0;
    uint8_t sink=0;
    /* Monocypher's crypto_aead_read verifies the full tag before writing
       any plaintext. Therefore failed authentication cannot modify out. */
    return (uint8_t)(crypto_aead_unlock(cap?out:&sink,cipher+(size_t)cap,key,nonce,
        an?aad:&empty,(size_t)an,cipher,(size_t)cap)==0);
}

/* Argon2id v1.3. The provider uses malloc-aligned blocks, no borrowed
   workspace, and does not retain any caller pointer. Bound both memory and
   time before allocation. All password-derived scratch is erased before free. */
#include <stdlib.h>
#define HUE_ARGON2_MAX_KIB UINT32_C(262144)
uint8_t hue_crypto_argon2id(const uint8_t *password,uint64_t pn,const uint8_t *salt,uint64_t sn,
    uint32_t memory_kib,uint32_t passes,uint32_t lanes,uint8_t *out,uint64_t cap) {
    if(pn>UINT32_MAX||(pn&&!password)||sn<16||sn>UINT32_MAX||!salt||!out||cap<16||cap>64||
       !lanes||lanes>16||!passes||passes>16||memory_kib<8*lanes||memory_kib>HUE_ARGON2_MAX_KIB)return 0;
    size_t bytes=(size_t)memory_kib*1024;
    void *work=malloc(bytes);
    if(!work)return 0;
    uint8_t scratch[64]={0};
    crypto_argon2_config config={CRYPTO_ARGON2_ID,memory_kib,passes,lanes};
    crypto_argon2_inputs input={pn?password:&empty,salt,(uint32_t)pn,(uint32_t)sn};
    crypto_argon2(scratch,(uint32_t)cap,work,config,input,crypto_argon2_no_extras);
    /* Explicitly wipe the entire allocation, including any rounded-off tail.
       The 256MiB hard cap is far below the upstream >32GiB wipe issue. */
    crypto_wipe(work,bytes);
    free(work);
    memcpy(out,scratch,(size_t)cap);
    crypto_wipe(scratch,sizeof scratch);
    return 1;
}

/* Public-input validation using the upstream point operations. Require
   canonical encoding, nonidentity, and prime subgroup membership [L]P=0.
   The provider's cofactored verification alone accepts low-order points
   and noncanonical encodings. Scalar and point are public. */
int hue_crypto_ed25519_point_valid(const uint8_t encoded[32]) {
    static const uint8_t identity[32]={1};
    static const uint8_t order[32]={0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0x10};
    ge point, sum, tmp;
    uint8_t roundtrip[32];
    if(!encoded||ge_frombytes_neg_vartime(&point,encoded))return 0;
    ge_tobytes(roundtrip,&point);
    /* The decoder returns the negative point: compare canonical y only.
       x=0 points have order <=2 and fail the subgroup/identity checks. */
    roundtrip[31]&=0x7f;
    if(memcmp(roundtrip,encoded,31)||roundtrip[31]!=(encoded[31]&0x7f)||!memcmp(roundtrip,identity,32))return 0;
    ge_cached addend;
    ge_cache(&addend,&point);
    ge_zero(&sum);
    for(int bit=252;bit>=0;--bit){
        ge_double(&sum,&sum,&tmp);
        if((order[bit/8]>>(bit%8))&1)ge_add(&sum,&sum,&addend);
    }
    ge_tobytes(roundtrip,&sum);
    return crypto_verify32(roundtrip,identity)==0;
}
