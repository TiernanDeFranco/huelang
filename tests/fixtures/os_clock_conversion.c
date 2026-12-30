#include "../../std/src/os/native.c"
#include <assert.h>
int main(void) {
    uint64_t result = 7;
    const uint64_t seconds = UINT64_MAX / HUE_NANOS_PER_SECOND;
    const uint64_t nanos = UINT64_MAX % HUE_NANOS_PER_SECOND;
    assert(combine_nanos(seconds, nanos, &result) == 1 && result == UINT64_MAX);
    result = 7;
    assert(combine_nanos(seconds, nanos + 1, &result) == 0 && result == 7);
    assert(combine_nanos(0, HUE_NANOS_PER_SECOND, &result) == 0 && result == 7);
    assert(combine_nanos(seconds + 1, 0, &result) == 0 && result == 7);
    assert(combine_nanos(1, 234, &result) == 1 && result == 1000000234);
    result = 7;
    assert(combine_millis(UINT64_MAX / 1000, UINT64_MAX % 1000, &result) == 1 && result == UINT64_MAX);
    result = 7;
    assert(combine_millis(UINT64_MAX / 1000, UINT64_MAX % 1000 + 1, &result) == 0 && result == 7);
    assert(combine_millis(0, 1000, &result) == 0 && result == 7);
#ifdef _WIN32
    assert(filetime_to_unix_millis(HUE_FILETIME_UNIX_EPOCH - 1, &result) == 0 && result == 7);
    assert(filetime_to_unix_millis(HUE_FILETIME_UNIX_EPOCH, &result) == 1 && result == 0);
    assert(filetime_to_unix_millis(HUE_FILETIME_UNIX_EPOCH + 9999, &result) == 1 && result == 0);
    assert(filetime_to_unix_millis(HUE_FILETIME_UNIX_EPOCH + 10000, &result) == 1 && result == 1);
#endif
    assert(hue_os_unix_millis(&result) && result > 0);
    assert(hue_os_sleep_millis(0));
    assert(!hue_os_sleep_millis(UINT32_MAX));
    assert(hue_os_sleep_millis(2));
    for (unsigned i = 0; i < 64; ++i) {
        uint64_t stamp;
        assert(hue_os_monotonic_nanos(&stamp));
        if (i > 0) assert(stamp >= result);
        result = stamp;
    }
    return 0;
}
