#include <stdint.h>

/* Application-specific assertion: this reviewed plugin exports
 * int32_t transform(int32_t), with no retained references or callbacks. */
typedef void (*HueDylibSymbol)(void);
extern HueDylibSymbol hue_dylib_lookup(void *handle, const char *name);
typedef int32_t (*Transform)(int32_t);

int32_t plugin_transform(void *handle, int32_t value, int32_t *out) {
    Transform transform = (Transform)hue_dylib_lookup(handle, "transform");
    if (!transform) return 1;
    *out = transform(value);
    return 0;
}
