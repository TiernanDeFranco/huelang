/* Compile this for each host, not with Cosmopolitan. */
#include <stdint.h>
#ifdef _WIN32
__declspec(dllexport)
#endif
double mix(int32_t a, double b, int32_t c) {
    return a + 2 * b + 3 * c;
}
