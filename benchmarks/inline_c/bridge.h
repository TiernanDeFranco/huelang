#ifndef HUE_BENCH_C_BRIDGE_H
#define HUE_BENCH_C_BRIDGE_H

#include <stdint.h>

struct Color {
    uint8_t r, g, b, a;
};

uint32_t mix(uint32_t x);
uint32_t luminance(uint8_t x);
void clear_color(struct Color *color);
double round_trip(double x);
uint32_t bias(uint32_t x);
double half_value(void);
int32_t half_is_exact(double half);

#endif
