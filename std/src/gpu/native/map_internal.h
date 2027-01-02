#ifndef HUE_GPU_MAP_INTERNAL_H
#define HUE_GPU_MAP_INTERNAL_H
#include "../../render/native/rhi.h"
#include <stdint.h>
#include <stdlib.h>

enum HueGpuMapElement {
    HUE_GPU_MAP_U32 = 1,
    HUE_GPU_MAP_I32 = 2,
    HUE_GPU_MAP_F32 = 3,
    HUE_GPU_MAP_U16 = 4,
    HUE_GPU_MAP_I16 = 5,
    HUE_GPU_MAP_U64 = 6,
    HUE_GPU_MAP_I64 = 7,
    HUE_GPU_MAP_U8 = 8,
    HUE_GPU_MAP_I8 = 9,
    HUE_GPU_MAP_F16_BITS = 10,
    HUE_GPU_MAP_U128 = 11,
    HUE_GPU_MAP_I128 = 12
};
#define HUE_GPU_MAP_PACKET 0x314d4748u /* HGM1, little endian */
#define HUE_GPU_MAP_NATIVE16_PACKET 0x324d4748u /* HGM2, native16 / 4-byte carrier */
#define HUE_GPU_MAP_PACKED16_PACKET 0x334d4748u /* HGM3, resident native two-byte scalar */

#define HUE_GPU_MAP_NATIVE64_PACKET 0x344d4748u /* HGM4, resident native eight-byte scalar */

#define HUE_GPU_MAP_PACKED8_PACKET 0x354d4748u /* HGM5, widened byte arithmetic / packed word resident storage */

#define HUE_GPU_MAP_F16_BITS_PACKET 0x364d4748u /* HGM6, nominal F16 raw-bit storage / exact sign flip */

 #define HUE_GPU_MAP_WIDE128_PACKET 0x374d4748u /* HGM7, two-u64 emulated integer storage */

static inline int hue_gpu_map_wide128_kind(uint32_t kind) {
    return kind == HUE_GPU_MAP_U128 || kind == HUE_GPU_MAP_I128;
}

static inline int hue_gpu_map_valid_kind(uint32_t kind) {
    return kind >= HUE_GPU_MAP_U32 && kind <= HUE_GPU_MAP_F32;
}
static inline int hue_gpu_map_native16_kind(uint32_t kind) {
    return kind == HUE_GPU_MAP_U16 || kind == HUE_GPU_MAP_I16;
}
static inline int hue_gpu_map_native64_kind(uint32_t kind) {
    return kind == HUE_GPU_MAP_U64 || kind == HUE_GPU_MAP_I64;
}
static inline int hue_gpu_map_packed8_kind(uint32_t kind) {
    return kind == HUE_GPU_MAP_U8 || kind == HUE_GPU_MAP_I8;
}
static inline int hue_gpu_map_f16_bits_kind(uint32_t kind) {
    return kind == HUE_GPU_MAP_F16_BITS;
}
static inline uint32_t hue_gpu_map_read_word(const uint8_t *p) {
    return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);
}

void *hue_gpu_map_prepare_owned(rhi_t *,const uint32_t *,uint64_t,uint32_t,uint32_t,uint32_t,int32_t *);

/* Call the already implemented provider factory; no graphics/swapchain setup
 * is added. Each prepared kernel owns its device, and closes it on failure.
 * Raw HueSL preparation is the unchanged u32 profile. Compiler-emitted typed
 * preparation unwraps only checked HGM1 or Metal-native HGM2, never guessed types. */
#define HUE_GPU_MAP_FACTORY(name, factory, native16) \
extern void *factory(uint32_t,uint32_t,int32_t *); \
static void *name##_kind(const uint32_t *words,uint64_t count,uint32_t width,uint32_t capacity,uint32_t kind,int32_t *status) { \
    if(!status) return NULL; \
    if(!words||count<5||count>SIZE_MAX/sizeof(uint32_t)||!width||!capacity||!(hue_gpu_map_valid_kind(kind)||((native16)&&hue_gpu_map_native16_kind(kind)))) { \
        *status=RHI_ERROR_INVALID_ARGUMENT;return NULL; \
    } \
    rhi_t *device=factory(0,0,status); \
    return hue_gpu_map_prepare_owned(device,words,count,width,capacity,kind,status); \
} \
void *name(const uint32_t *words,uint64_t count,uint32_t width,uint32_t capacity,int32_t *status) { \
    return name##_kind(words,count,width,capacity,HUE_GPU_MAP_U32,status); \
} \
void *name##_bytes(const uint8_t *bytes,uint64_t n,uint32_t width,uint32_t capacity,int32_t *status) { \
    if(!status) return NULL; \
    if(!bytes||n<36||n>16u*1024u*1024u||(n&3u)||!width||!capacity|| \
        !((hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_PACKET&&hue_gpu_map_valid_kind(hue_gpu_map_read_word(bytes+4)))|| \
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_NATIVE16_PACKET&&hue_gpu_map_native16_kind(hue_gpu_map_read_word(bytes+4))))|| \
        (uint64_t)hue_gpu_map_read_word(bytes+8)!=n-16u|| \
        hue_gpu_map_read_word(bytes+12)!=width) { \
        *status=RHI_ERROR_INVALID_ARGUMENT;return NULL; \
    } \
    uint32_t kind=hue_gpu_map_read_word(bytes+4); \
    if(hue_gpu_map_native16_kind(kind)&&!(native16)){*status=RHI_ERROR_UNSUPPORTED;return NULL;} \
    n-=16u;bytes+=16u; \
    uint32_t *words=malloc((size_t)n); \
    if(!words){*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;} \
    for(size_t i=0;i<(size_t)n/4u;++i)words[i]=hue_gpu_map_read_word(bytes+i*4u); \
    void *result=name##_kind(words,n/4u,width,capacity,kind,status);free(words);return result; \
}
#endif
