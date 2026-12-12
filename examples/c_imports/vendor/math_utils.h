#ifndef HUE_EXAMPLE_MATH_UTILS_H
#define HUE_EXAMPLE_MATH_UTILS_H

#include <stdint.h>

typedef uint32_t Channel;
enum { OPACITY_MAX = 255 };

Channel clamp_u32(Channel value, Channel lo, Channel hi);

static inline Channel opacity_max(void) {
    return OPACITY_MAX;
}

#endif
