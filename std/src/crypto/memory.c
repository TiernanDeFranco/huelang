#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
/* Caller owns live byte storage. Use the Windows secure-zero API when there,
 * otherwise volatile byte writes prevent this call being optimized away. */
void hue_crypto_wipe(uint8_t *out,uint64_t n) {
    if(!n)return;
    if(!out||n>SIZE_MAX)return;
#ifdef _WIN32
    SecureZeroMemory(out,(size_t)n);
#else
    volatile uint8_t *p=out;
    for(size_t i=0;i<(size_t)n;++i)p[i]=0;
#endif
}
