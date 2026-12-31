#include "rhi.h"

struct Kernel { uint32_t handle, capacity; };

int32_t hue_compute_prepare(void *device, const uint32_t *words, uint64_t count, uint32_t width,
                            uint32_t capacity, uint32_t force_cpu, struct Kernel *out)
{
    int32_t result;
    *out = (struct Kernel){0};
    if (count > SIZE_MAX / 4u || !capacity || !width || !device) return RHI_ERROR_INVALID_ARGUMENT;
    result = force_cpu ? RHI_ERROR_UNSUPPORTED :
        rhi_create_compute(device, words, (size_t)count * 4u, width, capacity, &out->handle);
    if (result != RHI_OK && result != RHI_ERROR_UNSUPPORTED) return result;
    out->capacity = capacity;
    return RHI_OK;
}

int32_t hue_compute_dispatch(void *device, uint32_t handle, const uint32_t *data, uint64_t count,
                             uint32_t *output, uint64_t size)
{
    if (count > UINT32_MAX || count != size) return RHI_ERROR_INVALID_ARGUMENT;
    return rhi_run_compute(device, handle, data, output, (uint32_t)count);
}

int32_t hue_compute_dispose(void *device, struct Kernel *kernel)
{
    int32_t result = kernel->handle ? rhi_destroy_compute(device, kernel->handle) : RHI_OK;
    if (result == RHI_OK) *kernel = (struct Kernel){0};
    return result;
}

/* GPU-resident operations use the existing Buffer/Pipeline and device types.
 * No fixed scalar-map fallback, hidden allocation or CPU buffer roundtrip. */
_Static_assert(sizeof(rhi_resident_limits_t)==24,"resident limits ABI");
int32_t hue_compute_resident_limits(void *device,rhi_resident_limits_t *out)
{
    return rhi_resident_limits(device,out);
}
int32_t hue_compute_create_storage(void *device,uint32_t access,uint64_t size,
                                    const uint8_t *initial,uint64_t initial_size,uint32_t *out)
{
    rhi_storage_desc_t desc;
    if(out)*out=0;
    if(!out||size>SIZE_MAX||initial_size>SIZE_MAX)return RHI_ERROR_INVALID_ARGUMENT;
    if(initial_size&&(!initial||initial_size!=size))return RHI_ERROR_INVALID_ARGUMENT;
    desc.size=(size_t)size;desc.data=initial_size?initial:NULL;desc.access=access;
    return rhi_create_resident_storage(device,&desc,out);
}
int32_t hue_compute_create_pipeline(void *device,const uint32_t *words,uint64_t count,uint32_t *out)
{
    if(out)*out=0;
    if(count>SIZE_MAX/sizeof(uint32_t))return RHI_ERROR_LIMIT;
    return rhi_create_resident_pipeline(device,words,(size_t)count*sizeof(uint32_t),out);
}
int32_t hue_compute_dispatch_buffers(void *device,uint32_t pipeline,const uint32_t *bindings,
                                     uint64_t count,uint32_t groups_x)
{
    if(count>UINT32_MAX)return RHI_ERROR_LIMIT;
    return rhi_dispatch_resident(device,pipeline,bindings,(uint32_t)count,groups_x);
}
int32_t hue_compute_destroy_pipeline(void *device,uint32_t pipeline)
{
    return rhi_destroy_resident_pipeline(device,pipeline);
}

_Static_assert(sizeof(rhi_compaction_limits_t)==8,"compaction limits ABI");
int32_t hue_compute_compaction_limits(void *device,rhi_compaction_limits_t *out)
{
    return rhi_compaction_limits(device,out);
}
int32_t hue_compute_compact_indices(void *device,uint32_t plan,uint32_t mask,
    uint32_t visible_ids,uint32_t count)
{
    return rhi_compact_indices(device,plan,mask,visible_ids,count);
}
