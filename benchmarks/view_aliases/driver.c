#include <stdint.h>
#include <stdio.h>
#include <windows.h>

typedef struct { int32_t items[4]; } Backing;
extern int32_t alias_kernel(Backing *, int32_t);

int main(void) {
    Backing backing = {{1, 2, 3, 4}};
    LARGE_INTEGER start, end, frequency;
    if (!QueryPerformanceFrequency(&frequency) || !QueryPerformanceCounter(&start)) {
        return 2;
    }

    int32_t result = 0;
    for (int32_t value = 0; value < ITERATIONS; ++value) {
        result = alias_kernel(&backing, value);
    }

    if (!QueryPerformanceCounter(&end)) {
        return 3;
    }
    if (result != ITERATIONS - 1 || backing.items[0] != 10 ||
        backing.items[1] != ITERATIONS - 1 || backing.items[2] != 3 ||
        backing.items[3] != ITERATIONS - 2) {
        return 4;
    }
    printf("%.6f\n", (double)(end.QuadPart - start.QuadPart) / (double)frequency.QuadPart * 1000.0);
    return 0;
}
