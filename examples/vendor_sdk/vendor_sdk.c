#include "vendor_sdk.h"
#include "hue_bridge.h"

#include <stdio.h>
#include <stdlib.h>

struct VendorHandle { int32_t value; };

struct VendorHandle *vendor_handle_new(int32_t value) {
    struct VendorHandle *handle = malloc(sizeof(*handle));
    if (handle) handle->value = value;
    return handle;
}

int32_t vendor_handle_value(struct VendorHandle *handle) {
    return handle->value;
}

void vendor_handle_release(struct VendorHandle *handle) {
    printf("handle=%d\n", (int)handle->value);
    free(handle);
}

int32_t vendor_run(TickCallback tick, int32_t input) {
    return tick(input);
}

int32_t vendor_report(int32_t platform, int32_t callback, int32_t roundtrip, int32_t failure) {
    struct VendorPacket packet = {4, {10, 20}};
    uint32_t sum = hue_sum_packet(packet);
    printf("platform=%d callback=%d roundtrip=%d caught=%d packet=%u\n",
           (int)platform, (int)callback, (int)roundtrip, (int)failure, (unsigned)sum);
    return callback == 12 && roundtrip == 33 && failure == -901 && sum == 34 ? 0 : 1;
}
