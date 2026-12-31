/* Native Mac factory; no DLL or runtime shader compiler. */
#include "rhi_metal.h"
#include <stdint.h>
extern uint64_t hue_window_native_window(void*);
void *hue_render_metal_open(void *window,uint32_t force,uint32_t validation,int32_t *status){
    rhi_device_desc_t desc={0};rhi_t *device=NULL;
    if(!status)return NULL;
    uint64_t handle=hue_window_native_window(window);
    if(!handle){*status=RHI_ERROR_INVALID_ARGUMENT;return NULL;}
    rhi_metal_surface_t surface={.abi_version=RHI_METAL_SURFACE_ABI_VERSION,.window=(void*)(uintptr_t)handle,.track_presentations=validation!=0};
    desc.backend=rhi_metal_backend();desc.backend_user=&surface;
    desc.force_bindful_fallback=force;desc.enable_validation=validation;
    *status=rhi_init(&desc,&device);return device;
}
void *hue_render_metal_open_offscreen(uint32_t force,uint32_t validation,int32_t *status){
    if(!status)return NULL;
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=force,.enable_validation=validation};
    rhi_t*device=NULL;*status=rhi_init(&desc,&device);return device;
}

uint64_t hue_render_metal_presented_frames(void*device){return rhi_metal_presented_frames(device);}
