#ifndef HUE_FFI_ROUND_TRIP_H
#define HUE_FFI_ROUND_TRIP_H

#include <stdint.h>

typedef int32_t (*ReadyCallback)(int32_t value);
int32_t ffi_run_callback(ReadyCallback callback, int32_t value);
int32_t check_hue_export(void);

#endif
