/* Optional test switches. Leave HUE_RENDER_TEST_FRAMES unset for an interactive preview. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

uint32_t stage_flag(const char *name)
{
    const char *value = getenv(name);
    return value && strcmp(value, "1") == 0;
}

uint32_t stage_last_frame(void)
{
    static uint64_t frames;
    const char *value = getenv("HUE_RENDER_TEST_FRAMES");
    char *end;
    unsigned long count;
    if (!value || *value < '0' || *value > '9') return 0;
    count = strtoul(value, &end, 10);
    return !*end && count && ++frames >= count;
}

void stage_report(int32_t status, uint32_t bindless, uint32_t mesh, uint32_t gpu_compute,
                  uint64_t draws, uint64_t gpu_ns)
{
    fprintf(stderr, "result=%d bindless=%u mesh=%u gpu_compute=%u draws=%llu gpu_ns=%llu\n",
        (int)status, (unsigned)bindless, (unsigned)mesh, (unsigned)(gpu_compute != 0),
        (unsigned long long)draws, (unsigned long long)gpu_ns);
}
