#include "bridge.h"
#include "vendor/image.h"

uint32_t mix(uint32_t x) {
    return x ^ (x >> 16);
}

uint32_t luminance(uint8_t x) {
    return (uint32_t)x;
}

void clear_color(struct Color *color) {
    color->r = 0;
    color->g = 0;
    color->b = 0;
}

double round_trip(double x) {
    return x;
}

static uint32_t add_bias(uint32_t x) {
    return x + HUE_IMAGE_BIAS;
}

uint32_t bias(uint32_t x) {
    return add_bias(x);
}

double half_value(void) {
    return 0.5;
}

int32_t half_is_exact(double half) {
    return half == 0.5;
}
