#include "state.h"
int main(void) {
    struct Native_Counter value = sample();
    if (value.points != 7 || value.hidden != 5 || value.ready != 1 || value.speed != 1.5f) return 1;
    value.points = -23; value.hidden = INT64_C(1234567890123); value.ready = 0; value.speed = 2.25f;
    struct Native_Counter result = roundtrip(value);
    if (result.points != value.points || result.hidden != value.hidden || result.ready != value.ready || result.speed != value.speed) return 2;
    value.ready = 2;
    result = roundtrip(value);
    return result.points || result.hidden || result.ready || result.speed != 0.0f ? 3 : 0;
}
