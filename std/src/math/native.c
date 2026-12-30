/* C99 scalar math bridge for the allocation-free Hue math module. */
#include <math.h>

float hue_math_sin(float value)
{
    return sinf(value);
}

float hue_math_cos(float value)
{
    return cosf(value);
}

float hue_math_sqrt(float value)
{
    return sqrtf(value);
}

float hue_math_pow(float value, float exponent)
{
    return powf(value, exponent);
}
