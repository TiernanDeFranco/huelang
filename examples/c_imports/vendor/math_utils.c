#include "math_utils.h"

Channel clamp_u32(Channel value, Channel lo, Channel hi) {
    if (value < lo) return lo;
    if (value > hi) return hi;
    return value;
}
