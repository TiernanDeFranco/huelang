#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <pthread.h>
#include <limits.h>
#include <string.h>
#include "map_internal.h"
#include "../../render/native/metal_compute_wire.h"

enum { RES_DEVICE=0x47504431u, RES_BUFFER=0x47504231u, RES_KERNEL=0x47504b31u };
typedef struct {
    uint32_t magic, refs;
    int owner_open;
    pthread_mutex_t lock;
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
} ResidentDevice;
typedef struct {
    uint32_t magic, kind, stride, capacity, initialized;
    ResidentDevice *owner;
    id<MTLBuffer> storage;
} ResidentBuffer;
typedef struct {
    uint32_t magic, kind, stride, width;
    ResidentDevice *owner;
    id<MTLComputePipelineState> pipeline;
} ResidentKernel;

_Static_assert(sizeof(uint32_t)==4 && sizeof(int32_t)==4 && sizeof(float)==4,
               "GPU scalar map requires four-byte native types");
_Static_assert(sizeof(uint16_t)==2 && sizeof(int16_t)==2,
               "Packed GPU map requires exact two-byte native types");
_Static_assert(sizeof(uint64_t)==8 && sizeof(int64_t)==8,
               "Native64 GPU map requires exact eight-byte native types");
_Static_assert(__BYTE_ORDER__==__ORDER_LITTLE_ENDIAN__, "Packed8 Metal byte ordering requires little endian");
_Static_assert(sizeof(uint8_t)==1 && sizeof(int8_t)==1,
               "Packed8 GPU map requires exact byte host types");
/* Exact nominal std::num::F16 C ABI is compiler-checked as one u16
 * at offset zero, alignment2. This transport copies the representation,
 * never evaluates it as a hardware float. */
typedef struct { uint16_t raw; } HueGpuF16Bits;
_Static_assert(sizeof(HueGpuF16Bits)==2 && _Alignof(HueGpuF16Bits)==2 && __builtin_offsetof(HueGpuF16Bits,raw)==0,
               "F16 raw GPU transport requires exact C layout");
typedef struct { uint64_t lo,hi; } HueGpuU128;
typedef struct { HueGpuU128 bits; } HueGpuI128;
_Static_assert(sizeof(HueGpuU128)==16 && _Alignof(HueGpuU128)==8 && __builtin_offsetof(HueGpuU128,lo)==0 && __builtin_offsetof(HueGpuU128,hi)==8,"wide unsigned ABI");
_Static_assert(sizeof(HueGpuI128)==16 && _Alignof(HueGpuI128)==8 && __builtin_offsetof(HueGpuI128,bits)==0,"wide signed ABI");
static uint32_t resident_stride(uint32_t kind) {
    return hue_gpu_map_wide128_kind(kind)?16u:hue_gpu_map_packed8_kind(kind)?1u:hue_gpu_map_native64_kind(kind)?8u:(hue_gpu_map_native16_kind(kind)||hue_gpu_map_f16_bits_kind(kind))?2u:hue_gpu_map_valid_kind(kind)?4u:0u;
}
/* Conservative native capability profile for packed storage, not a claim
 * of support for every integrated/discrete Metal GPU. The checked shader
 * pipeline must also be created successfully on this same selected device. */
static int resident_extended_supported(ResidentDevice *d) {
    if(@available(macOS 11.0,*))return [d->device supportsFamily:MTLGPUFamilyApple7];
    return 0;
}

/* All children retain this exact allocation (identity cannot be reused while
 * a child exists). Owner close never invalidates the queue or other children.
 * The Hue closer protocol itself rejects stale or unrelated opaque handles. */
static int retain_locked(ResidentDevice *d) {
    if(d->refs==UINT32_MAX)return 0;
    ++d->refs;return 1;
}
static void release_device(ResidentDevice *d) {
    pthread_mutex_lock(&d->lock);
    uint32_t remaining=--d->refs;
    pthread_mutex_unlock(&d->lock);
    if(remaining)return;
    [d->queue release];[d->device release];
    pthread_mutex_destroy(&d->lock);d->magic=0;free(d);
}

void *hue_gpu_resident_open(int32_t *status){@autoreleasepool{
    if(!status)return NULL;
    ResidentDevice *d=calloc(1,sizeof *d);
    if(!d){*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;}
    if(pthread_mutex_init(&d->lock,NULL)){free(d);*status=RHI_ERROR_BACKEND;return NULL;}
    d->device=MTLCreateSystemDefaultDevice();
    if(!d->device||!d->device.hasUnifiedMemory){
        [d->device release];pthread_mutex_destroy(&d->lock);free(d);
        *status=RHI_ERROR_UNSUPPORTED;return NULL;
    }
    d->queue=[d->device newCommandQueue];
    if(!d->queue){
        [d->device release];pthread_mutex_destroy(&d->lock);free(d);
        *status=RHI_ERROR_OUT_OF_MEMORY;return NULL;
    }
    d->magic=RES_DEVICE;d->refs=1;d->owner_open=1;*status=RHI_OK;return d;
}}
void hue_gpu_resident_close_device(void *opaque){
    ResidentDevice *d=opaque;
    if(!d||d->magic!=RES_DEVICE)return;
    pthread_mutex_lock(&d->lock);
    if(!d->owner_open){pthread_mutex_unlock(&d->lock);return;}
    d->owner_open=0;
    pthread_mutex_unlock(&d->lock);
    release_device(d);
}

void *hue_gpu_resident_allocate(void *opaque,uint32_t kind,uint32_t capacity,int32_t *status){@autoreleasepool{
    if(!status)return NULL;
    ResidentDevice *d=opaque;
    uint32_t stride=resident_stride(kind);
    if(!d||d->magic!=RES_DEVICE||!stride||!capacity){*status=RHI_ERROR_INVALID_ARGUMENT;return NULL;}
    if(stride!=4&&!resident_extended_supported(d)){*status=RHI_ERROR_UNSUPPORTED;return NULL;}
    if(capacity>HUE_METAL_COMPUTE_ELEMENTS){*status=RHI_ERROR_LIMIT;return NULL;}
    /* Packed8 uses complete physical uint words, including final padding.
     * The logical capacity remains exact. Capacity is already bounded. */
    size_t bytes=stride==1?((size_t)capacity+3u)&~(size_t)3u:(size_t)capacity*stride;
    if(bytes>d->device.maxBufferLength){*status=RHI_ERROR_LIMIT;return NULL;}
    ResidentBuffer *b=calloc(1,sizeof *b);
    if(!b){*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;}
    pthread_mutex_lock(&d->lock);
    if(!d->owner_open||!retain_locked(d)){
        pthread_mutex_unlock(&d->lock);free(b);*status=RHI_ERROR_INVALID_STATE;return NULL;
    }
    b->storage=[d->device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
    if(!b->storage||!b->storage.contents){
        [b->storage release];--d->refs;pthread_mutex_unlock(&d->lock);free(b);*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;
    }
    /* One-time packed-byte initialization: every physical word can be
     * read safely, including an uninitialized destination tail. Logical
     * initialized prefix remains zero until explicit upload/dispatch. */
    if(stride==1)memset(b->storage.contents,0,bytes);
    b->magic=RES_BUFFER;b->kind=kind;b->stride=stride;b->capacity=capacity;b->owner=d;
    pthread_mutex_unlock(&d->lock);*status=RHI_OK;return b;
}}
uint64_t hue_gpu_resident_storage_bytes(void *opaque){
    ResidentBuffer *b=opaque;
    if(!b||b->magic!=RES_BUFFER)return 0;
    ResidentDevice *d=b->owner;
    pthread_mutex_lock(&d->lock);
    uint64_t bytes=(uint64_t)b->storage.length;
    pthread_mutex_unlock(&d->lock);return bytes;
}
void hue_gpu_resident_close_buffer(void *opaque){
    ResidentBuffer *b=opaque;
    if(!b||b->magic!=RES_BUFFER)return;
    ResidentDevice *d=b->owner;
    pthread_mutex_lock(&d->lock);
    [b->storage release];b->magic=0;
    pthread_mutex_unlock(&d->lock);
    free(b);release_device(d);
}

void *hue_gpu_resident_prepare(const uint8_t *bytes,uint64_t n,void *opaque,uint32_t width,int32_t *status){@autoreleasepool{
    if(!status)return NULL;
    ResidentDevice *d=opaque;
    if(!d||d->magic!=RES_DEVICE||!bytes||n<36||n>16u*1024u*1024u||(n&3u)||
        !((hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_PACKET&&hue_gpu_map_valid_kind(hue_gpu_map_read_word(bytes+4)))||
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_PACKED16_PACKET&&hue_gpu_map_native16_kind(hue_gpu_map_read_word(bytes+4)))||
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_NATIVE64_PACKET&&hue_gpu_map_native64_kind(hue_gpu_map_read_word(bytes+4)))||
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_PACKED8_PACKET&&hue_gpu_map_packed8_kind(hue_gpu_map_read_word(bytes+4)))||
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_F16_BITS_PACKET&&hue_gpu_map_f16_bits_kind(hue_gpu_map_read_word(bytes+4)))||
          (hue_gpu_map_read_word(bytes)==HUE_GPU_MAP_WIDE128_PACKET&&hue_gpu_map_wide128_kind(hue_gpu_map_read_word(bytes+4))))||
        hue_gpu_map_read_word(bytes+8)!=n-16u||
        hue_gpu_map_read_word(bytes+12)!=width){
        *status=RHI_ERROR_INVALID_ARGUMENT;return NULL;
    }
    uint32_t kind=hue_gpu_map_read_word(bytes+4),stride=resident_stride(kind);
    if(stride!=4&&!resident_extended_supported(d)){*status=RHI_ERROR_UNSUPPORTED;return NULL;}
    bytes+=16;n-=16;
    uint32_t *words=malloc((size_t)n);
    if(!words){*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;}
    for(size_t i=0;i<(size_t)n/4;++i)words[i]=hue_gpu_map_read_word(bytes+i*4);
    rhi_metal_shader_t artifact;
    if(!hue_metal_parse_compute(words,(size_t)n,width,&artifact)){
        free(words);*status=RHI_ERROR_INVALID_ARGUMENT;return NULL;
    }
    if(width>d->device.maxThreadsPerThreadgroup.width){free(words);*status=RHI_ERROR_UNSUPPORTED;return NULL;}
    ResidentKernel *k=calloc(1,sizeof *k);
    if(!k){free(words);*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;}
    pthread_mutex_lock(&d->lock);
    if(!d->owner_open||!retain_locked(d)){
        pthread_mutex_unlock(&d->lock);free(k);free(words);*status=RHI_ERROR_INVALID_STATE;return NULL;
    }
    dispatch_data_t data=dispatch_data_create(artifact.library,artifact.library_size,
                         dispatch_get_global_queue(QOS_CLASS_DEFAULT,0),DISPATCH_DATA_DESTRUCTOR_DEFAULT);
    NSError *err=nil;
    id<MTLLibrary> lib=data?[d->device newLibraryWithData:data error:&err]:nil;
    if(data)dispatch_release(data);
    id<MTLFunction> f=lib?[lib newFunctionWithName:[NSString stringWithUTF8String:artifact.entry]]:nil;
    [lib release];free(words);
    if(f&&f.functionType==MTLFunctionTypeKernel)
        k->pipeline=[d->device newComputePipelineStateWithFunction:f error:&err];
    [f release];
    if(!k->pipeline||width>k->pipeline.maxTotalThreadsPerThreadgroup){
        *status=k->pipeline?RHI_ERROR_UNSUPPORTED:RHI_ERROR_BACKEND;
        [k->pipeline release];--d->refs;pthread_mutex_unlock(&d->lock);free(k);return NULL;
    }
    k->magic=RES_KERNEL;k->kind=kind;k->stride=stride;k->width=width;k->owner=d;
    pthread_mutex_unlock(&d->lock);*status=RHI_OK;return k;
}}
void hue_gpu_resident_close_kernel(void *opaque){
    ResidentKernel *k=opaque;
    if(!k||k->magic!=RES_KERNEL)return;
    ResidentDevice *d=k->owner;
    pthread_mutex_lock(&d->lock);[k->pipeline release];k->magic=0;pthread_mutex_unlock(&d->lock);
    free(k);release_device(d);
}

static int32_t upload_words(void *opaque,const void *input,uint64_t n,uint32_t kind){
    ResidentBuffer *b=opaque;
    if(!b||b->magic!=RES_BUFFER||b->kind!=kind||(n&&!input))return RHI_ERROR_INVALID_ARGUMENT;
    if(n>b->capacity)return RHI_ERROR_LIMIT;
    ResidentDevice *d=b->owner;
    pthread_mutex_lock(&d->lock);
    if(n){memcpy(b->storage.contents,input,(size_t)n*b->stride);if(n>b->initialized)b->initialized=(uint32_t)n;}
    pthread_mutex_unlock(&d->lock);return RHI_OK;
}
static int32_t download_words(void *opaque,void *output,uint64_t n,uint32_t kind){
    ResidentBuffer *b=opaque;
    if(!b||b->magic!=RES_BUFFER||b->kind!=kind||(n&&!output))return RHI_ERROR_INVALID_ARGUMENT;
    if(n>b->capacity)return RHI_ERROR_LIMIT;
    ResidentDevice *d=b->owner;
    pthread_mutex_lock(&d->lock);
    if(n>b->initialized){pthread_mutex_unlock(&d->lock);return RHI_ERROR_INVALID_STATE;}
    if(n)memcpy(output,b->storage.contents,(size_t)n*b->stride);
    pthread_mutex_unlock(&d->lock);return RHI_OK;
}
#define TRANSFER(suffix,type,kind) \
int32_t hue_gpu_resident_upload_##suffix(void *b,const type *p,uint64_t n){return upload_words(b,p,n,kind);} \
int32_t hue_gpu_resident_download_##suffix(void *b,type *p,uint64_t n){return download_words(b,p,n,kind);}
TRANSFER(u32,uint32_t,HUE_GPU_MAP_U32)
TRANSFER(i32,int32_t,HUE_GPU_MAP_I32)
TRANSFER(f32,float,HUE_GPU_MAP_F32)
TRANSFER(u16,uint16_t,HUE_GPU_MAP_U16)
TRANSFER(i16,int16_t,HUE_GPU_MAP_I16)
TRANSFER(u64,uint64_t,HUE_GPU_MAP_U64)
TRANSFER(i64,int64_t,HUE_GPU_MAP_I64)
TRANSFER(u8,uint8_t,HUE_GPU_MAP_U8)
TRANSFER(i8,int8_t,HUE_GPU_MAP_I8)
TRANSFER(f16,HueGpuF16Bits,HUE_GPU_MAP_F16_BITS)
TRANSFER(u128,HueGpuU128,HUE_GPU_MAP_U128)
TRANSFER(i128,HueGpuI128,HUE_GPU_MAP_I128)

int32_t hue_gpu_resident_dispatch(void *kernel,void *input,void *output,uint32_t count){@autoreleasepool{
    ResidentKernel *k=kernel;ResidentBuffer *a=input,*b=output;
    if(!k||k->magic!=RES_KERNEL||!a||a->magic!=RES_BUFFER||!b||b->magic!=RES_BUFFER||
        a==b||a->owner!=k->owner||b->owner!=k->owner||a->kind!=k->kind||b->kind!=k->kind||
        a->stride!=k->stride||b->stride!=k->stride)
        return RHI_ERROR_INVALID_ARGUMENT;
    if(count>a->capacity||count>b->capacity||count>HUE_METAL_COMPUTE_ELEMENTS)return RHI_ERROR_LIMIT;
    /* The packed8 workgroup size is physical words, not logical bytes. */
    uint32_t invocations=k->stride==1?(count+3u)/4u:count;
    if(invocations&&1+(invocations-1)/k->width>HUE_METAL_COMPUTE_GROUPS)return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    ResidentDevice *d=k->owner;
    pthread_mutex_lock(&d->lock);
    if(count>a->initialized){pthread_mutex_unlock(&d->lock);return RHI_ERROR_INVALID_STATE;}
    uint32_t size=k->stride==1?invocations*4u:count*k->stride,sizes[2]={size,size};
    id<MTLCommandBuffer> command=[d->queue commandBuffer];
    id<MTLComputeCommandEncoder> enc=command?[command computeCommandEncoder]:nil;
    if(!enc){pthread_mutex_unlock(&d->lock);return RHI_ERROR_BACKEND;}
    [enc setComputePipelineState:k->pipeline];
    [enc setBuffer:a->storage offset:0 atIndex:0];
    [enc setBuffer:b->storage offset:0 atIndex:1];
    [enc setBytes:&count length:4 atIndex:29];
    [enc setBytes:sizes length:sizeof(sizes) atIndex:30];
    [enc dispatchThreadgroups:MTLSizeMake(1+(invocations-1)/k->width,1,1)
        threadsPerThreadgroup:MTLSizeMake(k->width,1,1)];
    [enc endEncoding];[command commit];[command waitUntilCompleted];
    int32_t result=RHI_OK;
    if(command.status!=MTLCommandBufferStatusCompleted){b->initialized=0;result=RHI_ERROR_BACKEND;}
    else if(count>b->initialized)b->initialized=count;
    pthread_mutex_unlock(&d->lock);return result;
}}
