/* System entropy only. No fallback to time, PRNG, or partial success. */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include <stdint.h>
#include <stddef.h>
#include <limits.h>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#elif defined(__linux__)
#include <sys/random.h>
#include <errno.h>
#elif defined(__APPLE__)
#include <Security/SecRandom.h>
#endif

static void wipe_bytes(uint8_t *p, size_t n) {
    volatile uint8_t *v=p;
    while(n--) *v++=0;
}

#ifndef HUE_CRYPTO_RANDOM_TEST
static int random_chunk(uint8_t *out,size_t n) {
#if defined(_WIN32)
    return BCryptGenRandom(NULL,out,(ULONG)n,BCRYPT_USE_SYSTEM_PREFERRED_RNG)==0;
#elif defined(__linux__)
    size_t done=0;
    while(done<n) {
        const ssize_t got=getrandom(out+done,n-done,0);
        if(got<0 && errno==EINTR) continue;
        if(got<=0 || (size_t)got>n-done) return 0;
        done+=(size_t)got;
    }
    return 1;
#elif defined(__APPLE__)
    return SecRandomCopyBytes(kSecRandomDefault,n,out)==errSecSuccess;
#else
    (void)out;(void)n;return 0;
#endif
}
#endif
#ifndef HUE_CRYPTO_RANDOM_CHUNK
#if defined(__linux__)
#define HUE_CRYPTO_RANDOM_CHUNK 256u
#else
#define HUE_CRYPTO_RANDOM_CHUNK (1024u*1024u)
#endif
#endif

uint8_t hue_crypto_random(uint8_t *out,uint64_t size) {
    if(size==0)return 1;
    if(!out || size>SIZE_MAX)return 0;
    const size_t total=(size_t)size;
    size_t done=0;
    while(done<total) {
        const size_t remain=total-done;
        const size_t n=remain>HUE_CRYPTO_RANDOM_CHUNK?HUE_CRYPTO_RANDOM_CHUNK:remain;
        if(!random_chunk(out+done,n)) { wipe_bytes(out,total);return 0; }
        done+=n;
    }
    return 1;
}
