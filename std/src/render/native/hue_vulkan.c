#define RHI_VULKAN_NO_CORE
#include "rhi_vulkan.c"

#include <stdio.h>

#ifdef _WIN32
extern void *hue_window_native_hwnd(void *window);
#endif

static void hue_render_vulkan_log(void *user, const char *message)
{
    (void)user;
    fprintf(stderr, "%s\n", message);
}

#ifdef _WIN32
void *hue_render_vulkan_open(void *window, uint32_t force_bindful_fallback,
                             uint32_t enable_validation, int32_t *status)
{
    rhi_device_desc_t desc = {0};
    rhi_t *device = NULL;
    desc.backend = rhi_vulkan_backend();
    desc.force_bindful_fallback = force_bindful_fallback;
    desc.enable_validation = enable_validation;
    desc.log = hue_render_vulkan_log;
    desc.surface.win32_hwnd = hue_window_native_hwnd(window);
    if (!desc.surface.win32_hwnd) {
        *status = RHI_ERROR_INVALID_ARGUMENT;
        return NULL;
    }
    desc.surface.win32_hinstance = (void *)GetWindowLongPtrW(desc.surface.win32_hwnd, GWLP_HINSTANCE);
    *status = rhi_init(&desc, &device);
    return device;
}
#endif

void *hue_render_vulkan_open_offscreen(uint32_t force_bindful_fallback,
                                       uint32_t enable_validation, int32_t *status)
{
    rhi_device_desc_t desc = {0};
    rhi_t *device = NULL;
    if (!status) return NULL;
    desc.backend = rhi_vulkan_backend();
    desc.force_bindful_fallback = force_bindful_fallback;
    desc.enable_validation = enable_validation;
    desc.log = hue_render_vulkan_log;
    *status = rhi_init(&desc, &device);
    return device;
}
