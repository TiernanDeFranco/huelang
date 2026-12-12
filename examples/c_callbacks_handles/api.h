#ifndef HUE_EXAMPLE_API_H
#define HUE_EXAMPLE_API_H
#include <stdint.h>

typedef int32_t (*ChooseValue)(int32_t);
void *sample_create(int32_t value);
int32_t sample_read(void *sample);
void sample_close(void *sample);
int32_t apply_choice(ChooseValue choose, int32_t input);

#endif
