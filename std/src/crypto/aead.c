/* Provider-backed AES-256-GCM. A failed authentication never writes caller
 * plaintext. Ciphertext is transmitted as ciphertext || full 16-byte tag. */
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#elif defined(__linux__)
#include <openssl/evp.h>
#endif

typedef struct HueNonce { uint8_t bytes[12]; } HueNonce;
typedef struct AesKey {
#if defined(_WIN32)
    BCRYPT_ALG_HANDLE alg;
    BCRYPT_KEY_HANDLE key;
#elif defined(__linux__)
    uint8_t bytes[32];
#else
    uint8_t unavailable;
#endif
} AesKey;

static void erase(uint8_t *p,size_t n){volatile uint8_t *v=p;while(n--)*v++=0;}
void hue_aes256_gcm_close(void *opaque) {
    AesKey *key=(AesKey*)opaque;
    if(!key)return;
#if defined(_WIN32)
    if(key->key&&BCryptDestroyKey(key->key)!=0)abort();
    if(key->alg&&BCryptCloseAlgorithmProvider(key->alg,0)!=0)abort();
#endif
    erase((uint8_t*)key,sizeof(*key));free(key);
}
void *hue_aes256_gcm_open(const uint8_t *bytes,uint64_t n) {
    if(!bytes||n!=32)return NULL;
#if defined(_WIN32) || defined(__linux__)
    AesKey *key=(AesKey*)calloc(1,sizeof(*key));
    if(!key)return NULL;
#if defined(_WIN32)
    if(BCryptOpenAlgorithmProvider(&key->alg,BCRYPT_AES_ALGORITHM,NULL,0)!=0 ||
       BCryptSetProperty(key->alg,BCRYPT_CHAINING_MODE,(PUCHAR)BCRYPT_CHAIN_MODE_GCM,sizeof(BCRYPT_CHAIN_MODE_GCM),0)!=0 ||
       BCryptGenerateSymmetricKey(key->alg,&key->key,NULL,0,(PUCHAR)bytes,32,0)!=0) {
        hue_aes256_gcm_close(key);return NULL;
    }
#elif defined(__linux__)
    memcpy(key->bytes,bytes,32);
#endif
    return key;
#else
    return NULL;
#endif
}

static int process(AesKey *key,HueNonce nonce,const uint8_t *aad,size_t aad_n,
                   const uint8_t *input,size_t n,uint8_t *temp,uint8_t tag[16],int encrypt) {
#if defined(_WIN32)
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO auth;
    BCRYPT_INIT_AUTH_MODE_INFO(auth);
    auth.pbNonce=nonce.bytes;auth.cbNonce=12;
    auth.pbAuthData=aad_n?(PUCHAR)aad:NULL;auth.cbAuthData=(ULONG)aad_n;
    auth.pbTag=tag;auth.cbTag=16;
    ULONG written=0;
    NTSTATUS result=encrypt?
        BCryptEncrypt(key->key,n?(PUCHAR)input:NULL,(ULONG)n,&auth,NULL,0,n?temp:NULL,(ULONG)n,&written,0):
        BCryptDecrypt(key->key,n?(PUCHAR)input:NULL,(ULONG)n,&auth,NULL,0,n?temp:NULL,(ULONG)n,&written,0);
    return result==0&&written==n;
#elif defined(__linux__)
    EVP_CIPHER_CTX *ctx=EVP_CIPHER_CTX_new();
    if(!ctx)return 0;
    int ok=0,part=0,total=0,final=0;
    if(EVP_CipherInit_ex(ctx,EVP_aes_256_gcm(),NULL,NULL,NULL,encrypt)!=1)goto done;
    if(EVP_CIPHER_CTX_ctrl(ctx,EVP_CTRL_GCM_SET_IVLEN,12,NULL)!=1)goto done;
    if(EVP_CipherInit_ex(ctx,NULL,NULL,key->bytes,nonce.bytes,encrypt)!=1)goto done;
    if(aad_n&&EVP_CipherUpdate(ctx,NULL,&part,aad,(int)aad_n)!=1)goto done;
    if(!encrypt&&EVP_CIPHER_CTX_ctrl(ctx,EVP_CTRL_GCM_SET_TAG,16,tag)!=1)goto done;
    if(n) {
        if(EVP_CipherUpdate(ctx,temp,&part,input,(int)n)!=1||part<0||(size_t)part>n)goto done;
        total=part;
    }
    if(EVP_CipherFinal_ex(ctx,temp+total,&final)!=1||final<0||(size_t)total+(size_t)final!=n)goto done;
    if(encrypt&&EVP_CIPHER_CTX_ctrl(ctx,EVP_CTRL_GCM_GET_TAG,16,tag)!=1)goto done;
    ok=1;
done:
    EVP_CIPHER_CTX_free(ctx);return ok;
#else
    (void)key;(void)nonce;(void)aad;(void)aad_n;(void)input;(void)n;(void)temp;(void)tag;(void)encrypt;return 0;
#endif
}
static uint8_t seal_impl(void *opaque,HueNonce nonce,const uint8_t *aad,uint64_t aad_n,
    const uint8_t *plain,uint64_t n,uint8_t *out,uint64_t cap) {
    /* Shared portable provider size cap avoids narrowing and scratch overflow. */
    if(!opaque||!out||n>INT_MAX||aad_n>INT_MAX||cap!=n+16||(n&&!plain)||(aad_n&&!aad))return 0;
    uint8_t *temp=(uint8_t*)malloc((size_t)n+16);
    if(!temp)return 0;
    uint8_t tag[16]={0};
    int ok=process((AesKey*)opaque,nonce,aad,(size_t)aad_n,plain,(size_t)n,temp,tag,1);
    if(ok){memcpy(temp+(size_t)n,tag,16);memcpy(out,temp,(size_t)n+16);}
    erase(tag,16);erase(temp,(size_t)n+16);free(temp);
    return (uint8_t)(ok!=0);
}
static uint8_t open_impl(void *opaque,HueNonce nonce,const uint8_t *aad,uint64_t aad_n,
    const uint8_t *cipher,uint64_t n,uint8_t *out,uint64_t cap) {
    if(!opaque||!cipher||n<16||n-16>INT_MAX||aad_n>INT_MAX||cap!=n-16||(cap&&!out)||(aad_n&&!aad))return 0;
    const size_t plain_n=(size_t)cap;
    uint8_t *temp=(uint8_t*)malloc(plain_n+16);
    if(!temp)return 0;
    uint8_t tag[16];memcpy(tag,cipher+plain_n,16);
    int ok=process((AesKey*)opaque,nonce,aad,(size_t)aad_n,cipher,plain_n,temp,tag,0);
    if(ok&&plain_n)memcpy(out,temp,plain_n);
    erase(tag,16);erase(temp,plain_n+16);free(temp);
    return (uint8_t)(ok!=0);
}

static HueNonce nonce_words(uint32_t a,uint32_t b,uint32_t c) {
    HueNonce nonce;
    const uint32_t words[]={a,b,c};
    for(unsigned i=0;i<3;++i)
        for(unsigned j=0;j<4;++j)nonce.bytes[i*4+j]=(uint8_t)(words[i]>>(j*8));
    return nonce;
}
uint8_t hue_aes256_gcm_seal(void *opaque,uint32_t a,uint32_t b,uint32_t c,const uint8_t *aad,uint64_t aad_n,
    const uint8_t *plain,uint64_t n,uint8_t *out,uint64_t cap) {
    return seal_impl(opaque,nonce_words(a,b,c),aad,aad_n,plain,n,out,cap);
}
uint8_t hue_aes256_gcm_open_message(void *opaque,uint32_t a,uint32_t b,uint32_t c,const uint8_t *aad,uint64_t aad_n,
    const uint8_t *cipher,uint64_t n,uint8_t *out,uint64_t cap) {
    return open_impl(opaque,nonce_words(a,b,c),aad,aad_n,cipher,n,out,cap);
}
