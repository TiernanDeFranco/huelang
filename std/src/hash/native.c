// Allocation-free, explicitly little-endian, noncryptographic hashes.
// MurmurHash3 x86_32 by Austin Appleby, released into the public domain:
// https://github.com/aappleby/smhasher/blob/master/src/MurmurHash3.cpp
// Streaming keeps only the exact unfinished 0..3 bytes and 32-bit byte count.
// No architecture-dependent loads, no OS calls and no retained pointers.
#include <stdint.h>
#include <stddef.h>

uint64_t hue_std_hash_fnv1a64_extend(uint64_t state, const uint8_t *bytes, uint64_t n) {
    if (n > SIZE_MAX || (n && !bytes)) return state;
    for (size_t i=0; i<(size_t)n; ++i)
        state=(state^bytes[i])*UINT64_C(1099511628211);
    return state;
}

typedef struct NativeMurmur32 {
    uint32_t state, tail, used, length;
} NativeMurmur32;
_Static_assert(sizeof(NativeMurmur32)==16,"MurmurHash3 state C ABI");
_Static_assert(_Alignof(NativeMurmur32)==4,"MurmurHash3 state C ABI alignment");

static inline uint32_t key_mix(uint32_t k) {
    k*=UINT32_C(0xcc9e2d51);
    k=(k<<15)|(k>>17);
    return k*UINT32_C(0x1b873593);
}
static inline uint32_t block_mix(uint32_t h,uint32_t word) {
    h^=key_mix(word);
    h=(h<<13)|(h>>19);
    return h*5u+UINT32_C(0xe6546b64);
}
static inline uint32_t avalanche(uint32_t h) {
    h^=h>>16;h*=UINT32_C(0x85ebca6b);
    h^=h>>13;h*=UINT32_C(0xc2b2ae35);
    return h^(h>>16);
}
static inline uint32_t load_le32(const uint8_t *p) {
    return (uint32_t)p[0]|((uint32_t)p[1]<<8)|
           ((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);
}

NativeMurmur32 hue_std_hash_murmur3_32_extend(uint32_t h,uint32_t tail,uint32_t used,uint32_t length,
                                         const uint8_t *data,uint64_t n) {
    // Raw invalid callers do not introduce an out-of-range shift or load.
    if (used>3) return (NativeMurmur32){h,0,0,length};
    tail &= used ? ((UINT32_C(1) << (used*8u))-1u) : 0u;
    if (n>SIZE_MAX || (n&&!data)) return (NativeMurmur32){h,tail,used,length};
    size_t count=(size_t)n, i=0;
    length+=(uint32_t)n;
    while (used && i<count) {
        tail|=(uint32_t)data[i++]<<(used*8u);
        if (++used==4) {h=block_mix(h,tail);tail=0;used=0;}
    }
    while (count-i>=4) {
        h=block_mix(h,load_le32(data+i));i+=4;
    }
    while (i<count) tail|=(uint32_t)data[i++]<<(used++*8u);
    return (NativeMurmur32){h,tail,used,length};
}

uint8_t hue_std_hash_murmur3_32_words(const uint32_t *data,uint64_t n,uint32_t *out,uint64_t out_n) {
    if (n!=out_n || n>SIZE_MAX/sizeof(uint32_t) || (n&&(!data||!out))) return 0;
    // Each u32 represents its four little-endian message bytes, not a
    // machine-dependent memory interpretation. No secret-dependent claims.
    for (size_t i=0;i<(size_t)n;++i)
        out[i]=avalanche(block_mix(0,data[i])^4u);
    return 1;
}
