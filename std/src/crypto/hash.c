/* Standard cryptographic hashes and MACs from host-reviewed libraries.
 * The output is copied only after a complete successful digest.
 * No local homemade cipher, hash or key derivation. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <limits.h>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
/* Older minimum-Windows header settings hide these documented HKDF IDs.
 * The installed provider still decides support at runtime; failure is explicit. */
#ifndef KDF_HKDF_INFO
#define KDF_HKDF_INFO 20
#endif
#ifndef BCRYPT_HKDF_HASH_ALGORITHM
#define BCRYPT_HKDF_HASH_ALGORITHM L"HkdfHashAlgorithm"
#endif
#ifndef BCRYPT_HKDF_PRK_AND_FINALIZE
#define BCRYPT_HKDF_PRK_AND_FINALIZE L"HkdfPrkAndFinalize"
#endif
#elif defined(__linux__)
#include <openssl/evp.h>
#include <openssl/hmac.h>
#include <openssl/kdf.h>
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
#include <openssl/core_names.h>
#include <openssl/params.h>
#endif
#elif defined(__APPLE__)
#include <CommonCrypto/CommonDigest.h>
#include <CommonCrypto/CommonHMAC.h>
#endif

static void wipe_digest(uint8_t *p,size_t n) { volatile uint8_t *v=p; while(n--) *v++=0; }

static int hash256(const uint8_t *key,size_t key_n,const uint8_t *data,size_t n,uint8_t digest[32],int mac) {
    /* A non-null dummy pointer for empty inputs: empty HMAC key is valid.
       In particular OpenSSL's HMAC(NULL key) has a distinct meaning. */
    static const uint8_t empty=0;
    if(!key_n) key=&empty;
    if(!n) data=&empty;
#if defined(_WIN32)
    if(key_n>ULONG_MAX)return 0;
    BCRYPT_ALG_HANDLE alg=NULL;
    BCRYPT_HASH_HANDLE hash=NULL;
    int ok=0;
    if(BCryptOpenAlgorithmProvider(&alg,BCRYPT_SHA256_ALGORITHM,NULL,mac?BCRYPT_ALG_HANDLE_HMAC_FLAG:0)!=0)goto done;
    if(BCryptCreateHash(alg,&hash,NULL,0,mac?(PUCHAR)key:NULL,mac?(ULONG)key_n:0,0)!=0)goto done;
    while(n) {
        const ULONG chunk=n>ULONG_MAX?ULONG_MAX:(ULONG)n;
        if(BCryptHashData(hash,(PUCHAR)data,chunk,0)!=0)goto done;
        data+=chunk;n-=chunk;
    }
    ok=BCryptFinishHash(hash,digest,32,0)==0;
done:
    if(hash && BCryptDestroyHash(hash)!=0)ok=0;
    if(alg && BCryptCloseAlgorithmProvider(alg,0)!=0)ok=0;
    return ok;
#elif defined(__linux__)
    unsigned int written=0;
    if(mac) {
        if(key_n>INT_MAX)return 0;
        return HMAC(EVP_sha256(),key,(int)key_n,data,n,digest,&written)!=NULL && written==32;
    }
    return EVP_Digest(data,n,digest,&written,EVP_sha256(),NULL)==1 && written==32;
#elif defined(__APPLE__)
    if(mac) { CCHmac(kCCHmacAlgSHA256,key,key_n,data,n,digest);return 1; }
    CC_SHA256_CTX ctx;
    if(CC_SHA256_Init(&ctx)!=1)return 0;
    int ok=1;
    while(n) {
        const CC_LONG chunk=n>UINT32_MAX?UINT32_MAX:(CC_LONG)n;
        if(CC_SHA256_Update(&ctx,data,chunk)!=1){ok=0;break;}
        data+=chunk;n-=chunk;
    }
    if(ok)ok=CC_SHA256_Final(digest,&ctx)==1;
    wipe_digest((uint8_t*)&ctx,sizeof(ctx));
    return ok;
#else
    (void)key;(void)key_n;(void)data;(void)n;(void)digest;(void)mac;return 0;
#endif
}
static uint8_t compute(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap,int mac) {
    if(cap!=32 || !out || key_n>SIZE_MAX || n>SIZE_MAX || (key_n&&!key) || (n&&!data))return 0;
    uint8_t digest[32]={0};
    const int ok=hash256(key,(size_t)key_n,data,(size_t)n,digest,mac);
    if(ok)memcpy(out,digest,sizeof digest);
    wipe_digest(digest,sizeof digest);
    return (uint8_t)(ok!=0);
}
uint8_t hue_crypto_sha256(const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    return compute(NULL,0,data,n,out,cap,0);
}
uint8_t hue_crypto_hmac_sha256(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    return compute(key,key_n,data,n,out,cap,1);
}

/* Both tags have a fixed public length. Volatile accesses preserve the
 * complete traversal rather than permit a library memcmp/early exit.
 * Native instruction audit is separate from functional verification. */
static uint8_t equal32(const uint8_t *a,const uint8_t *b) {
    const volatile uint8_t *av=a,*bv=b;
    uint32_t diff=0;
    for(size_t i=0;i<32;++i)diff|=(uint32_t)(av[i]^bv[i]);
    return (uint8_t)(diff==0);
}
int32_t hue_crypto_verify_hmac_sha256(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,const uint8_t *tag,uint64_t cap) {
    if(cap!=32 || !tag || key_n>SIZE_MAX || n>SIZE_MAX || (key_n&&!key) || (n&&!data))return -1;
    uint8_t digest[32]={0};
    const int ok=hash256(key,(size_t)key_n,data,(size_t)n,digest,1);
    const int32_t result=ok?(int32_t)equal32(digest,tag):-1;
    wipe_digest(digest,sizeof(digest));
    return result;
}

/* HKDF expansion over a 32-byte SHA-256 PRK.
 * The Windows and Linux paths delegate to the provider KDF. CommonCrypto
 * does not expose HKDF consistently, so its path composes its HMAC service
 * exactly as RFC 5869 specifies. No fallback on failure. */
#define HUE_HKDF_LIMIT (255u*32u)
#define HUE_HKDF_INFO_LIMIT 1024u
static int expand256(const uint8_t prk[32],const uint8_t *info,size_t info_n,uint8_t *out,size_t n) {
    static const uint8_t empty=0;
    if(!info_n)info=&empty;
#if defined(_WIN32)
    BCRYPT_ALG_HANDLE alg=NULL;
    BCRYPT_KEY_HANDLE key=NULL;
    int ok=0;
    ULONG written=0;
    BCryptBuffer info_buffer={(ULONG)info_n,KDF_HKDF_INFO,(void*)info};
    BCryptBufferDesc params={BCRYPTBUFFER_VERSION,1,&info_buffer};
    if(BCryptOpenAlgorithmProvider(&alg,L"HKDF",NULL,0)!=0)goto done;
    if(BCryptGenerateSymmetricKey(alg,&key,NULL,0,(PUCHAR)prk,32,0)!=0)goto done;
    if(BCryptSetProperty(key,BCRYPT_HKDF_HASH_ALGORITHM,(PUCHAR)BCRYPT_SHA256_ALGORITHM,
        sizeof(BCRYPT_SHA256_ALGORITHM),0)!=0)goto done;
    if(BCryptSetProperty(key,BCRYPT_HKDF_PRK_AND_FINALIZE,NULL,0,0)!=0)goto done;
    ok=BCryptKeyDerivation(key,info_n?&params:NULL,out,(ULONG)n,&written,0)==0 && written==n;
done:
    if(key && BCryptDestroyKey(key)!=0)ok=0;
    if(alg && BCryptCloseAlgorithmProvider(alg,0)!=0)ok=0;
    return ok;
#elif defined(__linux__)
    EVP_PKEY_CTX *ctx=EVP_PKEY_CTX_new_id(EVP_PKEY_HKDF,NULL);
    size_t written=n;
    if(!ctx)return 0;
    int ok=EVP_PKEY_derive_init(ctx)>0 &&
        EVP_PKEY_CTX_set_hkdf_mode(ctx,EVP_PKEY_HKDEF_MODE_EXPAND_ONLY)>0 &&
        EVP_PKEY_CTX_set_hkdf_md(ctx,EVP_sha256())>0 &&
        EVP_PKEY_CTX_set1_hkdf_key(ctx,prk,32)>0 &&
        (!info_n||EVP_PKEY_CTX_add1_hkdf_info(ctx,info,(int)info_n)>0) &&
        EVP_PKEY_derive(ctx,out,&written)>0 && written==n;
    EVP_PKEY_CTX_free(ctx);
    return ok;
#elif defined(__APPLE__)
    uint8_t block[32]={0};
    size_t done=0;
    for(unsigned index=1;done<n;++index) {
        CCHmacContext ctx;
        uint8_t counter=(uint8_t)index;
        CCHmacInit(&ctx,kCCHmacAlgSHA256,prk,32);
        if(index>1)CCHmacUpdate(&ctx,block,32);
        if(info_n)CCHmacUpdate(&ctx,info,info_n);
        CCHmacUpdate(&ctx,&counter,1);
        CCHmacFinal(&ctx,block);
        const size_t take=n-done<32?n-done:32;
        memcpy(out+done,block,take);done+=take;
        wipe_digest((uint8_t*)&ctx,sizeof ctx);
    }
    wipe_digest(block,sizeof block);
    return 1;
#else
    (void)prk;(void)info;(void)info_n;(void)out;(void)n;return 0;
#endif
}
uint8_t hue_crypto_hkdf_expand_sha256(const uint8_t *prk,uint64_t prk_n,const uint8_t *info,uint64_t info_n,uint8_t *out,uint64_t n) {
    if(prk_n!=32||!prk||info_n>HUE_HKDF_INFO_LIMIT||(info_n&&!info)||n>HUE_HKDF_LIMIT||(n&&!out))return 0;
    if(!n)return 1;
    uint8_t scratch[HUE_HKDF_LIMIT];
    const int ok=expand256(prk,info,(size_t)info_n,scratch,(size_t)n);
    if(ok)memcpy(out,scratch,(size_t)n);
    wipe_digest(scratch,sizeof scratch);
    return (uint8_t)(ok!=0);
}

/* Streaming SHA-2 digests. An opaque handle owns provider state; updates
 * never retain caller memory. Terminal states refuse further operations. */
#include <stdlib.h>
typedef struct {
    unsigned width;
    int terminal,mac;
#if defined(_WIN32)
    BCRYPT_ALG_HANDLE alg;
    BCRYPT_HASH_HANDLE hash;
#elif defined(__linux__)
    EVP_MD_CTX *ctx;
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
    EVP_MAC_CTX *mac_ctx;
#else
    HMAC_CTX *mac_ctx;
#endif
#elif defined(__APPLE__)
    union { CC_SHA256_CTX sha256; CC_SHA512_CTX sha512; CCHmacContext mac; } ctx;
#endif
} HueCryptoHash;
void hue_crypto_hash_close(void *raw) {
    HueCryptoHash *h=(HueCryptoHash*)raw;
    if(!h)return;
#if defined(_WIN32)
    if(h->hash)BCryptDestroyHash(h->hash);
    if(h->alg)BCryptCloseAlgorithmProvider(h->alg,0);
#elif defined(__linux__)
    EVP_MD_CTX_free(h->ctx);
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
    EVP_MAC_CTX_free(h->mac_ctx);
#else
    HMAC_CTX_free(h->mac_ctx);
#endif
#endif
    wipe_digest((uint8_t*)h,sizeof(*h));free(h);
}
static void *hash_begin(unsigned width,const uint8_t *key,uint64_t key_n,int mac) {
    if((width!=32&&width!=64)||key_n>SIZE_MAX||(key_n&&!key))return NULL;
    static const uint8_t empty=0;
    if(!key_n)key=&empty;
    HueCryptoHash *h=(HueCryptoHash*)calloc(1,sizeof(*h));
    if(!h)return NULL;
    h->width=width;h->mac=mac;
#if defined(_WIN32)
    if(key_n<=ULONG_MAX &&
       BCryptOpenAlgorithmProvider(&h->alg,width==32?BCRYPT_SHA256_ALGORITHM:BCRYPT_SHA512_ALGORITHM,NULL,mac?BCRYPT_ALG_HANDLE_HMAC_FLAG:0)==0 &&
       BCryptCreateHash(h->alg,&h->hash,NULL,0,mac?(PUCHAR)key:NULL,mac?(ULONG)key_n:0,0)==0)return h;
#elif defined(__linux__)
    if(mac) {
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
        EVP_MAC *method=EVP_MAC_fetch(NULL,"HMAC",NULL);
        if(method) {
            h->mac_ctx=EVP_MAC_CTX_new(method);
            EVP_MAC_free(method);
        }
        char sha256[]="SHA256",sha512[]="SHA512";
        OSSL_PARAM params[]={OSSL_PARAM_construct_utf8_string(OSSL_MAC_PARAM_DIGEST,width==32?sha256:sha512,0),OSSL_PARAM_construct_end()};
        if(h->mac_ctx&&EVP_MAC_init(h->mac_ctx,key,(size_t)key_n,params)==1)return h;
#else
        if(key_n<=INT_MAX) {
            h->mac_ctx=HMAC_CTX_new();
            if(h->mac_ctx&&HMAC_Init_ex(h->mac_ctx,key,(int)key_n,width==32?EVP_sha256():EVP_sha512(),NULL)==1)return h;
        }
#endif
    } else {
        h->ctx=EVP_MD_CTX_new();
        if(h->ctx&&EVP_DigestInit_ex(h->ctx,width==32?EVP_sha256():EVP_sha512(),NULL)==1)return h;
    }
#elif defined(__APPLE__)
    if(mac){CCHmacInit(&h->ctx.mac,width==32?kCCHmacAlgSHA256:kCCHmacAlgSHA512,key,(size_t)key_n);return h;}
    if((width==32?CC_SHA256_Init(&h->ctx.sha256):CC_SHA512_Init(&h->ctx.sha512))==1)return h;
#endif
    hue_crypto_hash_close(h);return NULL;
}
void *hue_crypto_sha256_begin(void){return hash_begin(32,NULL,0,0);}
void *hue_crypto_sha512_begin(void){return hash_begin(64,NULL,0,0);}
void *hue_crypto_hmac_sha256_begin(const uint8_t *key,uint64_t n){return hash_begin(32,key,n,1);}
void *hue_crypto_hmac_sha512_begin(const uint8_t *key,uint64_t n){return hash_begin(64,key,n,1);}
uint8_t hue_crypto_hash_update(void *raw,const uint8_t *data,uint64_t n) {
    HueCryptoHash *h=(HueCryptoHash*)raw;
    if(!h||h->terminal||n>SIZE_MAX||(n&&!data))return 0;
    if(!n)return 1;
    int ok=1;
#if defined(_WIN32) || defined(__APPLE__)
    while(n) {
        const uint32_t chunk=n>UINT32_MAX?UINT32_MAX:(uint32_t)n;
#if defined(_WIN32)
        ok=BCryptHashData(h->hash,(PUCHAR)data,chunk,0)==0;
#else
        if(h->mac)CCHmacUpdate(&h->ctx.mac,data,chunk);
        else ok=(h->width==32?CC_SHA256_Update(&h->ctx.sha256,data,chunk):CC_SHA512_Update(&h->ctx.sha512,data,chunk))==1;
#endif
        if(!ok)break;
        data+=chunk;n-=chunk;
    }
#elif defined(__linux__)
    if(h->mac) {
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
        ok=EVP_MAC_update(h->mac_ctx,data,(size_t)n)==1;
#else
        ok=HMAC_Update(h->mac_ctx,data,(size_t)n)==1;
#endif
    } else ok=EVP_DigestUpdate(h->ctx,data,(size_t)n)==1;
#else
    ok=0;
#endif
    if(!ok)h->terminal=1;
    return (uint8_t)ok;
}
uint8_t hue_crypto_hash_finish(void *raw,uint8_t *out,uint64_t cap) {
    HueCryptoHash *h=(HueCryptoHash*)raw;
    if(!h||h->terminal||cap!=h->width||!out)return 0;
    uint8_t digest[64]={0};
    h->terminal=1;
    int ok=0;
#if defined(_WIN32)
    ok=BCryptFinishHash(h->hash,digest,h->width,0)==0;
#elif defined(__linux__)
    if(h->mac) {
#if OPENSSL_VERSION_NUMBER >= 0x30000000L
        size_t written=0;
        ok=EVP_MAC_final(h->mac_ctx,digest,&written,sizeof digest)==1&&written==h->width;
#else
        unsigned int written=0;
        ok=HMAC_Final(h->mac_ctx,digest,&written)==1&&written==h->width;
#endif
    } else {
        unsigned int written=0;
        ok=EVP_DigestFinal_ex(h->ctx,digest,&written)==1&&written==h->width;
    }
#elif defined(__APPLE__)
    if(h->mac){CCHmacFinal(&h->ctx.mac,digest);ok=1;}
    else ok=(h->width==32?CC_SHA256_Final(digest,&h->ctx.sha256):CC_SHA512_Final(digest,&h->ctx.sha512))==1;
#endif
    if(ok)memcpy(out,digest,h->width);
    wipe_digest(digest,sizeof digest);
    return (uint8_t)ok;
}
uint8_t hue_crypto_sha512(const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    if(cap!=64||!out||n>SIZE_MAX||(n&&!data))return 0;
    void *h=hue_crypto_sha512_begin();
    if(!h)return 0;
    uint8_t ok=hue_crypto_hash_update(h,data,n)&&hue_crypto_hash_finish(h,out,cap);
    hue_crypto_hash_close(h);
    return ok;
}

/* Finalize a MAC without exposing a generated tag. Full fixed-length
 * comparison, no secret-dependent early exit. */
int32_t hue_crypto_hmac_finish_verify(void *raw,const uint8_t *expected,uint64_t cap) {
    HueCryptoHash *h=(HueCryptoHash*)raw;
    if(!h||!h->mac||h->terminal||cap!=h->width||!expected)return -1;
    uint8_t digest[64]={0};
    if(!hue_crypto_hash_finish(h,digest,cap)){wipe_digest(digest,sizeof digest);return -1;}
    const volatile uint8_t *a=digest,*b=expected;
    uint32_t diff=0;
    for(size_t i=0;i<(size_t)cap;++i)diff|=(uint32_t)(a[i]^b[i]);
    wipe_digest(digest,sizeof digest);
    return (int32_t)(diff==0);
}
uint8_t hue_crypto_hmac_sha512(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,uint8_t *out,uint64_t cap) {
    if(cap!=64||!out||n>SIZE_MAX||(n&&!data))return 0;
    void *h=hue_crypto_hmac_sha512_begin(key,key_n);
    if(!h)return 0;
    uint8_t ok=hue_crypto_hash_update(h,data,n)&&hue_crypto_hash_finish(h,out,cap);
    hue_crypto_hash_close(h);return ok;
}
int32_t hue_crypto_verify_hmac_sha512(const uint8_t *key,uint64_t key_n,const uint8_t *data,uint64_t n,const uint8_t *tag,uint64_t cap) {
    if(cap!=64||!tag||n>SIZE_MAX||(n&&!data))return -1;
    void *h=hue_crypto_hmac_sha512_begin(key,key_n);
    if(!h)return -1;
    int32_t ok=hue_crypto_hash_update(h,data,n)?hue_crypto_hmac_finish_verify(h,tag,cap):-1;
    hue_crypto_hash_close(h);return ok;
}
