#include "map_internal.h"
#include <stdlib.h>
#include <string.h>

typedef struct HueGpuMap {
    rhi_t *device;
    uint32_t handle,capacity,kind;
    uint32_t *carrier_in,*carrier_out;
} HueGpuMap;

void *hue_gpu_map_prepare_owned(rhi_t *device,const uint32_t *words,uint64_t count,
                               uint32_t width,uint32_t capacity,uint32_t kind,int32_t *status)
{
    if(!device) { /* preserve genuine errors, never null with success */
        if(status&&*status==RHI_OK)*status=RHI_ERROR_BACKEND;
        return NULL;
    }
    if(!status||*status!=RHI_OK) {rhi_shutdown(device);return NULL;}
    HueGpuMap *kernel=calloc(1,sizeof *kernel);
    if(!kernel){*status=RHI_ERROR_OUT_OF_MEMORY;rhi_shutdown(device);return NULL;}
    int32_t rc=rhi_create_compute(device,words,(size_t)count*sizeof(uint32_t),
                                  width,capacity,&kernel->handle);
    if(rc!=RHI_OK||!kernel->handle){
        *status=rc==RHI_OK?RHI_ERROR_BACKEND:rc;
        rhi_shutdown(device);free(kernel);return NULL;
    }
    if(hue_gpu_map_native16_kind(kind)){
        if((uint64_t)capacity*sizeof(uint32_t)>SIZE_MAX){
            *status=RHI_ERROR_LIMIT;
            (void)rhi_destroy_compute(device,kernel->handle);rhi_shutdown(device);free(kernel);return NULL;
        }
        /* Prepare-owned independent carrier words. The native provider
         * already checked its capacity/limits; never allocate per dispatch. */
        kernel->carrier_in=malloc((size_t)capacity*sizeof(uint32_t));
        kernel->carrier_out=malloc((size_t)capacity*sizeof(uint32_t));
        if(!kernel->carrier_in||!kernel->carrier_out){
            *status=RHI_ERROR_OUT_OF_MEMORY;
            free(kernel->carrier_in);free(kernel->carrier_out);
            (void)rhi_destroy_compute(device,kernel->handle);rhi_shutdown(device);free(kernel);return NULL;
        }
    }
    kernel->device=device;kernel->capacity=capacity;kernel->kind=kind;
    *status=RHI_OK;
    return kernel;
}

/* Legacy admitted scalars are exactly one four-byte word. The existing fixed
 * RHI path accesses caller memory solely through memcpy in its real backends;
 * converting to the transport pointer type does not dereference it here. */
_Static_assert(sizeof(uint32_t)==4 && sizeof(int32_t)==4 && sizeof(float)==4,
               "GPU scalar map requires four-byte native types");
_Static_assert(_Alignof(int32_t)>=_Alignof(uint32_t) && _Alignof(float)>=_Alignof(uint32_t),
               "GPU scalar map requires native word alignment");

static int32_t hue_gpu_map_words(void *opaque,const void *input,uint64_t count,
                                void *output,uint64_t output_count,uint32_t kind)
{
    HueGpuMap *kernel=opaque;
    /* A mismatched kernel is a normal error, before any GPU dispatch or writes;
     * storage is never reinterpreted under an unauthenticated element kind. */
    if(!kernel||kernel->kind!=kind||count!=output_count||(count&&(!input||!output)))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(count>kernel->capacity||count>UINT32_MAX)return RHI_ERROR_LIMIT;
    return rhi_run_compute(kernel->device,kernel->handle,(const uint32_t*)input,
                           (uint32_t*)output,(uint32_t)count);
}

int32_t hue_gpu_map(void *opaque,const uint32_t *input,uint64_t count,
                    uint32_t *output,uint64_t output_count)
{
    return hue_gpu_map_words(opaque,input,count,output,output_count,HUE_GPU_MAP_U32);
}

int32_t hue_gpu_map_i32(void *opaque,const int32_t *input,uint64_t count,
                        int32_t *output,uint64_t output_count)
{
    return hue_gpu_map_words(opaque,input,count,output,output_count,HUE_GPU_MAP_I32);
}

int32_t hue_gpu_map_f32(void *opaque,const float *input,uint64_t count,
                        float *output,uint64_t output_count)
{
    return hue_gpu_map_words(opaque,input,count,output,output_count,HUE_GPU_MAP_F32);
}

_Static_assert(sizeof(uint16_t)==2 && sizeof(int16_t)==2 && sizeof(int32_t)==4,
               "GPU native16 map requires exact integer widths");

static int32_t hue_gpu_map_native16(void *opaque,const void *input,uint64_t count,
                                  void *output,uint64_t output_count,uint32_t kind)
{
    HueGpuMap *kernel=opaque;
    if(!kernel||kernel->kind!=kind||count!=output_count||(count&&(!input||!output)))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(count>kernel->capacity||count>UINT32_MAX)return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    if(!kernel->carrier_in||!kernel->carrier_out)return RHI_ERROR_INVALID_STATE;
    /* Signed carrier is sign-extended i32; unsigned carrier is zero-extended.
     * memcpy transports exact signed representation without alias violations. */
    for(size_t i=0;i<(size_t)count;++i){
        if(kind==HUE_GPU_MAP_I16){
            int16_t v;int32_t w;
            memcpy(&v,(const unsigned char*)input+2*i,2);w=v;
            memcpy(&kernel->carrier_in[i],&w,4);
        }else{
            uint16_t v;memcpy(&v,(const unsigned char*)input+2*i,2);
            kernel->carrier_in[i]=v;
        }
    }
    int32_t rc=rhi_run_compute(kernel->device,kernel->handle,kernel->carrier_in,
                              kernel->carrier_out,(uint32_t)count);
    if(rc!=RHI_OK)return rc;
    /* Validate ALL returned carrier words before any caller output changes. */
    for(size_t i=0;i<(size_t)count;++i){
        if(kind==HUE_GPU_MAP_I16){
            int32_t w;memcpy(&w,&kernel->carrier_out[i],4);
            if(w<INT16_MIN||w>INT16_MAX)return RHI_ERROR_BACKEND;
        }else if(kernel->carrier_out[i]>UINT16_MAX)return RHI_ERROR_BACKEND;
    }
    for(size_t i=0;i<(size_t)count;++i){
        if(kind==HUE_GPU_MAP_I16){
            int32_t w;int16_t v;memcpy(&w,&kernel->carrier_out[i],4);v=(int16_t)w;
            memcpy((unsigned char*)output+2*i,&v,2);
        }else{
            uint16_t v=(uint16_t)kernel->carrier_out[i];
            memcpy((unsigned char*)output+2*i,&v,2);
        }
    }
    return RHI_OK;
}
int32_t hue_gpu_map_u16(void *opaque,const uint16_t *input,uint64_t count,
                        uint16_t *output,uint64_t output_count)
{
    return hue_gpu_map_native16(opaque,input,count,output,output_count,HUE_GPU_MAP_U16);
}
int32_t hue_gpu_map_i16(void *opaque,const int16_t *input,uint64_t count,
                        int16_t *output,uint64_t output_count)
{
    return hue_gpu_map_native16(opaque,input,count,output,output_count,HUE_GPU_MAP_I16);
}

void hue_gpu_map_close(void *opaque)
{
    HueGpuMap *kernel=opaque;
    if(!kernel)return;
    /* Even a device-lost destroy error must release the owning device. */
    (void)rhi_destroy_compute(kernel->device,kernel->handle);
    rhi_shutdown(kernel->device);
    free(kernel->carrier_in);free(kernel->carrier_out);free(kernel);
}
