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
    uint32_t magic, kind, capacity, initialized;
    ResidentDevice *owner;
    id<MTLBuffer> storage;
} ResidentBuffer;
typedef struct {
    uint32_t magic, kind, width;
    ResidentDevice *owner;
    id<MTLComputePipelineState> pipeline;
} ResidentKernel;

_Static_assert(sizeof(uint32_t)==4 && sizeof(int32_t)==4 && sizeof(float)==4,
               "GPU scalar map requires four-byte native types");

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
    if(!d||d->magic!=RES_DEVICE||!hue_gpu_map_valid_kind(kind)||!capacity){*status=RHI_ERROR_INVALID_ARGUMENT;return NULL;}
    if(capacity>HUE_METAL_COMPUTE_ELEMENTS||capacity>d->device.maxBufferLength/4){*status=RHI_ERROR_LIMIT;return NULL;}
    ResidentBuffer *b=calloc(1,sizeof *b);
    if(!b){*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;}
    pthread_mutex_lock(&d->lock);
    if(!d->owner_open||!retain_locked(d)){
        pthread_mutex_unlock(&d->lock);free(b);*status=RHI_ERROR_INVALID_STATE;return NULL;
    }
    b->storage=[d->device newBufferWithLength:(size_t)capacity*4 options:MTLResourceStorageModeShared];
    if(!b->storage||!b->storage.contents){
        [b->storage release];--d->refs;pthread_mutex_unlock(&d->lock);free(b);*status=RHI_ERROR_OUT_OF_MEMORY;return NULL;
    }
    b->magic=RES_BUFFER;b->kind=kind;b->capacity=capacity;b->owner=d;
    pthread_mutex_unlock(&d->lock);*status=RHI_OK;return b;
}}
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
        hue_gpu_map_read_word(bytes)!=HUE_GPU_MAP_PACKET||
        !hue_gpu_map_valid_kind(hue_gpu_map_read_word(bytes+4))||
        hue_gpu_map_read_word(bytes+8)!=n-16u||
        hue_gpu_map_read_word(bytes+12)!=width){
        *status=RHI_ERROR_INVALID_ARGUMENT;return NULL;
    }
    uint32_t kind=hue_gpu_map_read_word(bytes+4);bytes+=16;n-=16;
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
    k->magic=RES_KERNEL;k->kind=kind;k->width=width;k->owner=d;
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
    if(n){memcpy(b->storage.contents,input,(size_t)n*4);if(n>b->initialized)b->initialized=(uint32_t)n;}
    pthread_mutex_unlock(&d->lock);return RHI_OK;
}
static int32_t download_words(void *opaque,void *output,uint64_t n,uint32_t kind){
    ResidentBuffer *b=opaque;
    if(!b||b->magic!=RES_BUFFER||b->kind!=kind||(n&&!output))return RHI_ERROR_INVALID_ARGUMENT;
    if(n>b->capacity)return RHI_ERROR_LIMIT;
    ResidentDevice *d=b->owner;
    pthread_mutex_lock(&d->lock);
    if(n>b->initialized){pthread_mutex_unlock(&d->lock);return RHI_ERROR_INVALID_STATE;}
    if(n)memcpy(output,b->storage.contents,(size_t)n*4);
    pthread_mutex_unlock(&d->lock);return RHI_OK;
}
#define TRANSFER(suffix,type,kind) \
int32_t hue_gpu_resident_upload_##suffix(void *b,const type *p,uint64_t n){return upload_words(b,p,n,kind);} \
int32_t hue_gpu_resident_download_##suffix(void *b,type *p,uint64_t n){return download_words(b,p,n,kind);}
TRANSFER(u32,uint32_t,HUE_GPU_MAP_U32)
TRANSFER(i32,int32_t,HUE_GPU_MAP_I32)
TRANSFER(f32,float,HUE_GPU_MAP_F32)

int32_t hue_gpu_resident_dispatch(void *kernel,void *input,void *output,uint32_t count){@autoreleasepool{
    ResidentKernel *k=kernel;ResidentBuffer *a=input,*b=output;
    if(!k||k->magic!=RES_KERNEL||!a||a->magic!=RES_BUFFER||!b||b->magic!=RES_BUFFER||
        a==b||a->owner!=k->owner||b->owner!=k->owner||a->kind!=k->kind||b->kind!=k->kind)
        return RHI_ERROR_INVALID_ARGUMENT;
    if(count>a->capacity||count>b->capacity||count>HUE_METAL_COMPUTE_ELEMENTS||
        (count&&1+(count-1)/k->width>HUE_METAL_COMPUTE_GROUPS))return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    ResidentDevice *d=k->owner;
    pthread_mutex_lock(&d->lock);
    if(count>a->initialized){pthread_mutex_unlock(&d->lock);return RHI_ERROR_INVALID_STATE;}
    uint32_t size=count*4,sizes[2]={size,size};
    id<MTLCommandBuffer> command=[d->queue commandBuffer];
    id<MTLComputeCommandEncoder> enc=command?[command computeCommandEncoder]:nil;
    if(!enc){pthread_mutex_unlock(&d->lock);return RHI_ERROR_BACKEND;}
    [enc setComputePipelineState:k->pipeline];
    [enc setBuffer:a->storage offset:0 atIndex:0];
    [enc setBuffer:b->storage offset:0 atIndex:1];
    [enc setBytes:&count length:4 atIndex:29];
    [enc setBytes:sizes length:sizeof(sizes) atIndex:30];
    [enc dispatchThreadgroups:MTLSizeMake(1+(count-1)/k->width,1,1)
        threadsPerThreadgroup:MTLSizeMake(k->width,1,1)];
    [enc endEncoding];[command commit];[command waitUntilCompleted];
    int32_t result=RHI_OK;
    if(command.status!=MTLCommandBufferStatusCompleted){b->initialized=0;result=RHI_ERROR_BACKEND;}
    else if(count>b->initialized)b->initialized=count;
    pthread_mutex_unlock(&d->lock);return result;
}}
