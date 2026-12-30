#ifndef HUE_VENDOR_SDK_H
#define HUE_VENDOR_SDK_H

#include <stdint.h>

#ifdef __cplusplus
#define HUE_VENDOR_EXTERN extern "C"
#define HUE_VENDOR_NOEXCEPT noexcept
#else
#define HUE_VENDOR_EXTERN
#define HUE_VENDOR_NOEXCEPT
#endif

#define VENDOR_PACKET_CODE (1u << 2)

typedef int32_t (*TickCallback)(int32_t value);
struct VendorHandle;

HUE_VENDOR_EXTERN struct VendorHandle *vendor_handle_new(int32_t arg0) HUE_VENDOR_NOEXCEPT;
HUE_VENDOR_EXTERN int32_t vendor_handle_value(struct VendorHandle *arg0) HUE_VENDOR_NOEXCEPT;
HUE_VENDOR_EXTERN void vendor_handle_release(struct VendorHandle *arg0) HUE_VENDOR_NOEXCEPT;

HUE_VENDOR_EXTERN int32_t vendor_run(TickCallback arg0, int32_t arg1) HUE_VENDOR_NOEXCEPT;
HUE_VENDOR_EXTERN int32_t vendor_cpp_bridge(int32_t arg0) HUE_VENDOR_NOEXCEPT;
HUE_VENDOR_EXTERN int32_t vendor_cpp_observe(int32_t arg0) HUE_VENDOR_NOEXCEPT;
HUE_VENDOR_EXTERN int32_t vendor_report(int32_t platform, int32_t callback, int32_t roundtrip, int32_t failure) HUE_VENDOR_NOEXCEPT;

#undef HUE_VENDOR_EXTERN
#undef HUE_VENDOR_NOEXCEPT

#endif
