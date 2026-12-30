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
