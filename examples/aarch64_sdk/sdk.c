#include "sdk.h"
#include <stddef.h>
unsigned long sdk_scalar(unsigned long input) { return input + 3UL; }
struct Packet sdk_packet(struct Packet input) { input.first += 1; input.second += 3; return input; }
// Minimal hosted-ABI fixture runtime. No proprietary SDK, no system libc.
void *memcpy(void *dest, const void *src, size_t n) {
    unsigned char *d=dest; const unsigned char *s=src; for (size_t i=0;i<n;i++) d[i]=s[i]; return dest;
}
void *memset(void *dest, int c, size_t n) {
    unsigned char *d=dest; for (size_t i=0;i<n;i++) d[i]=(unsigned char)c; return dest;
}
__attribute__((noreturn)) static void fixture_exit(int value) {
    register long x0 __asm__("x0") = value;
    register long x8 __asm__("x8") = 93;
    __asm__ volatile("svc 0" : : "r"(x0), "r"(x8) : "memory");
    for (;;) {}
}
__attribute__((noreturn)) void abort(void) { fixture_exit(2); }
__attribute__((noreturn)) void _start(void) { fixture_exit(game_main()); }
