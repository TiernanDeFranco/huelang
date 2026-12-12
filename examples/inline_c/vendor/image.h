#ifndef HUE_EXAMPLE_IMAGE_H
#define HUE_EXAMPLE_IMAGE_H

#include <stdint.h>

#define HUE_IMAGE_BIAS 5u

struct Image {
    int32_t width;
    int32_t height;
};

int32_t image_width(const struct Image *img);

#endif
