#include "bridge.h"

#ifdef _WIN32
#include <windows.h>
#endif

int32_t hue_on_ready(int32_t value);

int32_t ffi_run_callback(ReadyCallback callback, int32_t value) {
    return callback(value);
}

int32_t check_hue_export(void) {
#ifdef _WIN32
    HMODULE executable = GetModuleHandleW(NULL);
    ReadyCallback exported = (ReadyCallback)GetProcAddress(executable, "hue_on_ready");
    if (exported == NULL || exported(-4) != 0) {
        return -1;
    }
#endif
    return hue_on_ready(17);
}
