/* Win32 adapter for the backend-neutral RHI and the D3D12 provider DLL. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include "rhi.h"
#include <stdio.h>

extern void *hue_window_native_hwnd(void *window);

static void hue_d3d12_log(void *user, const char *message)
{
    (void)user;
    fprintf(stderr, "%s\n", message);
}

void *hue_render_d3d12_open(void *window, uint32_t validation, int32_t *status)
{
    rhi_device_desc_t desc = {0};
    rhi_t *device = NULL;
    HWND hwnd;

    if (!status) return NULL;
    hwnd = (HWND)hue_window_native_hwnd(window);
    if (!hwnd) {
        *status = RHI_ERROR_INVALID_ARGUMENT;
        return NULL;
    }
    desc.surface.win32_hwnd = hwnd;
    desc.surface.win32_hinstance = (void *)GetWindowLongPtrW(hwnd, GWLP_HINSTANCE);
    desc.backend = rhi_d3d12_backend();
    desc.enable_validation = validation;
    desc.log = hue_d3d12_log;
    *status = rhi_init(&desc, &device);
    return device;
}

void *hue_render_d3d12_open_with_options(void *window, uint32_t force,
                                        uint32_t validation, int32_t *status)
{
    if (!status) return NULL;
    if (force) {
        *status = RHI_ERROR_UNSUPPORTED;
        return NULL;
    }
    return hue_render_d3d12_open(window, validation, status);
}

/* Same real GPU/queue provider, with an explicitly empty surface descriptor. */
void *hue_render_d3d12_open_offscreen(uint32_t force, uint32_t validation,
                                     int32_t *status)
{
    rhi_device_desc_t desc = {0};
    rhi_t *device = NULL;
    if (!status) return NULL;
    if (force) {
        *status = RHI_ERROR_UNSUPPORTED;
        return NULL;
    }
    desc.backend = rhi_d3d12_backend();
    desc.enable_validation = validation;
    desc.log = hue_d3d12_log;
    *status = rhi_init(&desc, &device);
    return device;
}
