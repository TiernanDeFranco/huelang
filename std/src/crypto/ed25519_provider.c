/* RFC 8032 Ed25519, not the BLAKE2b EdDSA variant in base Monocypher. */
#include "vendor/monocypher-4.0.3/hue_prefix.h"
#include "vendor/monocypher-4.0.3/monocypher-ed25519.c"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
extern int hue_crypto_ed25519_point_valid(const uint8_t encoded[32]);
static const uint8_t empty=0;
uint8_t hue_crypto_ed25519_public(const uint8_t *seed,uint64_t n,uint8_t *out,uint64_t cap){
    if(!seed||n!=32||!out||cap!=32)return 0;
    uint8_t local_seed[32],secret[64],public_key[32];
    memcpy(local_seed,seed,32);
    crypto_ed25519_key_pair(secret,public_key,local_seed);
    memcpy(out,public_key,32);
    crypto_wipe(secret,sizeof secret);
    crypto_wipe(local_seed,sizeof local_seed);
    return 1;
}
uint8_t hue_crypto_ed25519_sign(const uint8_t *seed,uint64_t n,const uint8_t *msg,uint64_t mn,uint8_t *out,uint64_t cap){
    if(!seed||n!=32||!out||cap!=64||mn>SIZE_MAX||(mn&&!msg))return 0;
    uint8_t local_seed[32],secret[64],public_key[32],sig[64];
    memcpy(local_seed,seed,32);
    crypto_ed25519_key_pair(secret,public_key,local_seed);
    crypto_ed25519_sign(sig,secret,mn?msg:&empty,(size_t)mn);
    crypto_wipe(secret,sizeof secret);
    crypto_wipe(local_seed,sizeof local_seed);
    memcpy(out,sig,64);
    return 1;
}
uint8_t hue_crypto_ed25519_verify(const uint8_t *key,uint64_t kn,const uint8_t *msg,uint64_t mn,const uint8_t *sig,uint64_t sn){
    if(!key||kn!=32||!sig||sn!=64||mn>SIZE_MAX||(mn&&!msg))return 0;
    if(!hue_crypto_ed25519_point_valid(key)||!hue_crypto_ed25519_point_valid(sig))return 0;
    return (uint8_t)(crypto_ed25519_check(sig,key,mn?msg:&empty,(size_t)mn)==0);
}
