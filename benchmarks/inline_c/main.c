#include "bridge.h"

struct Image {
    int32_t width;
    int32_t height;
};

int32_t image_width(const struct Image *img);

int main(void) {
    const struct Image image = {17, 4};
    int32_t width = image_width(&image);
    struct Color color = {7, 9, 11, 255};
    clear_color(&color);
    uint32_t level = luminance(91);
    uint32_t biased = bias(1);
    double half = round_trip(half_value());
    int32_t float_ok = half_is_exact(half);
    return width == 17 && color.r == 0 && color.g == 0 && color.b == 0 && color.a == 255 &&
        level == 91 && biased == 6 && mix(65536) == 65537 && float_ok == 1 ? 0 : 1;
}
