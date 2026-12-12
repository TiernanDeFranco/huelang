#include "api.h"
#include <stdlib.h>

void *sample_create(int32_t value) {
    int32_t *sample = malloc(sizeof(*sample));
    if (sample != NULL) {
        *sample = value;
    }
    return sample;
}

int32_t sample_read(void *sample) {
    return *(int32_t *)sample;
}

void sample_close(void *sample) {
    free(sample);
}

int32_t apply_choice(ChooseValue choose, int32_t input) {
    return choose(input);
}
