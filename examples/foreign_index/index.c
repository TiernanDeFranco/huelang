#include <stdint.h>

uint32_t hue_find_index(const uint8_t (*data)[4]) {
#ifdef HUE_BAD_INDEX
    // Test-only fault injection. Do not use this build as production output.
    (void)data;
    return 4u;
#else
    // The Hue declaration requires a readable initialized extent of four.
    // The implementation returns an index in that extent.
    return (*data)[3] == 44u ? 3u : 0u;
#endif
}
