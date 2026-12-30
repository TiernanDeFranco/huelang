#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

uint32_t render_demo_force_fallback(void)
{
    const char *value = getenv("HUE_RENDER_FALLBACK");
    return value && strcmp(value, "1") == 0;
}

uint32_t render_demo_frame_limit(void)
{
    const char *value = getenv("HUE_RENDER_TEST_FRAMES");
    char *end;
    unsigned long long count;
    if (!value || *value < '0' || *value > '9') return 0;
    count = strtoull(value, &end, 10);
    return *end || count > UINT32_MAX ? 0 : (uint32_t)count;
}

uint32_t render_demo_last_frame(uint32_t *remaining)
{
    if (*remaining == 0) return 0;
    --*remaining;
    return *remaining == 0;
}

void render_demo_report(const char *stage, int32_t status)
{
    fprintf(stderr, "%s (%d)\n", stage, (int)status);
}
