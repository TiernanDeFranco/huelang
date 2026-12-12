#include <stdint.h>

typedef struct { int32_t items[4]; } Backing;

int32_t alias_kernel(Backing *backing, int32_t value) {
    int32_t *left = backing->items;
    int32_t *right = backing->items + 1;
    int32_t old = right[0];
    left[1] = 10;
    left[0] = right[0];
    right[0] = value;
    right[2] = old;
    return left[1];
}
