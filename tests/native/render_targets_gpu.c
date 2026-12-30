#define GLFW_INCLUDE_VULKAN
#include <GLFW/glfw3.h>
#include "rhi.h"

#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef RHI_TARGET_SHADER_DIR
#define RHI_TARGET_SHADER_DIR "target/render_quad/shaders"
#endif

enum {
    TARGET_WIDTH = 64,
    TARGET_HEIGHT = 64,
    TARGET_ROW_PITCH = TARGET_WIDTH * 4 + 16,
    CHECKER_SIZE = 64,
    CHECKER_CELL = 8
};

typedef struct target_draw {
    rhi_buffer_t vertices;
    rhi_texture_t image;
    rhi_sampler_t sampler;
} target_draw_t;

typedef struct shader_file {
    uint32_t *words;
    size_t size;
} shader_file_t;

typedef struct target_log {
    int validation_error;
    int validation_unavailable;
} target_log_t;

static const float quad_vertices[][4] = {
    { -0.78f, -0.78f, 0.0f, 0.0f }, {  0.78f, -0.78f, 1.0f, 0.0f },
    {  0.78f,  0.78f, 1.0f, 1.0f }, { -0.78f, -0.78f, 0.0f, 0.0f },
    {  0.78f,  0.78f, 1.0f, 1.0f }, { -0.78f,  0.78f, 0.0f, 1.0f }
};

static const rhi_auto_bind_t target_bindings[] = {
    { offsetof(target_draw_t, vertices), 0, RHI_RESOURCE_BUFFER },
    { offsetof(target_draw_t, image), 1, RHI_RESOURCE_TEXTURE },
    { offsetof(target_draw_t, sampler), 2, RHI_RESOURCE_SAMPLER }
};

static void checkerboard(uint8_t pixels[CHECKER_SIZE * CHECKER_SIZE * 4])
{
    static const uint8_t colors[2][4] = {
        { 19, 44, 75, 255 }, { 19, 245, 184, 255 }
    };
    uint32_t x, y;
    for (y = 0; y < CHECKER_SIZE; ++y) {
        for (x = 0; x < CHECKER_SIZE; ++x) {
            const uint32_t cell = (x / CHECKER_CELL + y / CHECKER_CELL) % 2;
            memcpy(pixels + (y * CHECKER_SIZE + x) * 4u, colors[cell], 4u);
        }
    }
}

static int32_t create_surface(void *user, void *instance, void *surface)
{
    return (int32_t)glfwCreateWindowSurface((VkInstance)instance, user, NULL,
                                            (VkSurfaceKHR *)surface);
}

static void surface_extent(void *user, uint32_t *width, uint32_t *height)
{
    int w = 0, h = 0;
    glfwGetFramebufferSize((GLFWwindow *)user, &w, &h);
    *width = (uint32_t)w;
    *height = (uint32_t)h;
}

static void glfw_error(int code, const char *message)
{
    fprintf(stderr, "GLFW %d: %s\n", code, message);
}

static void rhi_log(void *user, const char *message)
{
    target_log_t *log = (target_log_t *)user;
    fprintf(stderr, "%s\n", message);
    if (strstr(message, "validation error") || strstr(message, "Validation Error"))
        log->validation_error = 1;
    if (strstr(message, "VK_LAYER_KHRONOS_validation unavailable"))
        log->validation_unavailable = 1;
}

static int check_result(rhi_result_t result, const char *call)
{
    if (result == RHI_OK) return 1;
    fprintf(stderr, "%s: %s (%d)\n", call, rhi_result_string(result), (int)result);
    return 0;
}

static int read_shader(const char *dir, const char *name, shader_file_t *shader)
{
    char path[4096];
    FILE *file;
    long size;
    int written = snprintf(path, sizeof(path), "%s/%s", dir, name);
    if (written < 0 || (size_t)written >= sizeof(path)) return 0;
    file = fopen(path, "rb");
    if (!file) return 0;
    if (fseek(file, 0, SEEK_END) != 0 || (size = ftell(file)) < 20 || size % 4 != 0 ||
        fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return 0;
    }
    shader->size = (size_t)size;
    shader->words = (uint32_t *)malloc(shader->size);
    if (!shader->words || fread(shader->words, 1, shader->size, file) != shader->size ||
        shader->words[0] != UINT32_C(0x07230203)) {
        free(shader->words);
        shader->words = NULL;
        shader->size = 0;
    }
    fclose(file);
    return shader->words != NULL;
}

static int create_pipeline(rhi_t *rhi, const char *shader_dir, rhi_pipeline_t *out)
{
    static const char *names[] = {
        "quad.bindless.vert.spv", "quad.bindless.frag.spv",
        "quad.fallback.vert.spv", "quad.fallback.frag.spv"
    };
    shader_file_t shaders[4] = { { 0, 0 }, { 0, 0 }, { 0, 0 }, { 0, 0 } };
    rhi_pipeline_desc_t desc = {0};
    size_t i;
    int ok = 0;
    for (i = 0; i < sizeof(shaders) / sizeof(shaders[0]); ++i) {
        if (!read_shader(shader_dir, names[i], &shaders[i])) {
            fprintf(stderr, "Cannot read SPIR-V: %s/%s\n", shader_dir, names[i]);
            goto done;
        }
    }
    desc.vertex.bindless_spirv = shaders[0].words;
    desc.vertex.bindless_size = shaders[0].size;
    desc.fragment.bindless_spirv = shaders[1].words;
    desc.fragment.bindless_size = shaders[1].size;
    desc.vertex.fallback_spirv = shaders[2].words;
    desc.vertex.fallback_size = shaders[2].size;
    desc.fragment.fallback_spirv = shaders[3].words;
    desc.fragment.fallback_size = shaders[3].size;
    desc.auto_bind = target_bindings;
    desc.auto_bind_count = sizeof(target_bindings) / sizeof(target_bindings[0]);
    desc.push_size = sizeof(target_draw_t);
    ok = check_result(rhi_create_pipeline(rhi, &desc, out), "rhi_create_pipeline");
done:
    for (i = 0; i < sizeof(shaders) / sizeof(shaders[0]); ++i) free(shaders[i].words);
    return ok;
}

static rhi_buffer_t gpu_indices, retired_indices;
static int use_indexed;
static int draw(rhi_t *rhi, rhi_pipeline_t pipeline, target_draw_t draw_data)
{
    if (!check_result(rhi_set_pipeline(rhi, pipeline), "rhi_set_pipeline")) return 0;
    if (!check_result(rhi_push_constants(rhi, &draw_data, sizeof(draw_data)),
                     "rhi_push_constants")) return 0;

    if (use_indexed) {
        if (rhi_draw_indexed(rhi, gpu_indices, 6, 2, 0, 1, 0) != RHI_ERROR_INVALID_ARGUMENT ||
            rhi_draw_indexed(rhi, gpu_indices, 6, 1, 0, 0, 0) != RHI_ERROR_INVALID_ARGUMENT ||
            rhi_draw_indexed(rhi, UINT32_MAX, 6, 1, 0, 1, 0) != RHI_ERROR_INVALID_HANDLE ||
            rhi_draw_indexed(rhi, retired_indices, 6, 1, 0, 1, 0) != RHI_ERROR_INVALID_HANDLE)
            return 0;
        return check_result(rhi_draw_indexed(rhi, gpu_indices, 6, 1, -1, 2, 3), "rhi_draw_indexed");
    }
    return check_result(rhi_draw(rhi, 6, 0), "rhi_draw");
}

int main(int argc, char **argv)
{
    const char *shader_dir = argc > 1 ? argv[1] : RHI_TARGET_SHADER_DIR;
    const int force_fallback = argc > 2 && strcmp(argv[2], "--force-fallback") == 0;
    use_indexed = argc > 3 && strcmp(argv[3], "--indexed") == 0;
    static const uint32_t indices[] = {99, 1, 2, 3, 1, 3, 6};
    const rhi_buffer_desc_t index_desc = {sizeof(indices), indices};
    uint8_t pixels[CHECKER_SIZE * CHECKER_SIZE * 4];
    uint8_t readback_pixels[TARGET_HEIGHT * TARGET_ROW_PITCH];
    const rhi_buffer_desc_t buffer = { sizeof(quad_vertices), quad_vertices };
    const rhi_texture_desc_t texture = { CHECKER_SIZE, CHECKER_SIZE, pixels };
    const rhi_sampler_desc_t sampler = { RHI_FILTER_NEAREST, RHI_ADDRESS_CLAMP };
    const rhi_target_desc_t target_desc = {
        TARGET_WIDTH, TARGET_HEIGHT, 1, RHI_TARGET_FORMAT_RGBA8_SRGB
    };
    const rhi_pass_desc_t pass = { { 0.018f, 0.022f, 0.034f, 1.0f } };
    const float target_clear[4] = { 0.0f, 0.0f, 0.0f, 1.0f };
    rhi_device_desc_t device = {0};
    target_draw_t draw_data = {0};
    target_log_t log = {0};
    GLFWwindow *window = NULL;
    rhi_t *rhi = NULL;
    rhi_pipeline_t pipeline = 0;
    rhi_target_t target = 0;
    rhi_texture_t target_texture = 0;
    rhi_texture_t source_texture = 0;
    rhi_target_readback_desc_t readback = {
        readback_pixels, sizeof(readback_pixels), TARGET_ROW_PITCH
    };
    int result = EXIT_FAILURE;
    int feedback_checked = 0;

    if ((argc > 2 && !force_fallback && strcmp(argv[2], "--auto") != 0) ||
        (argc > 3 && !use_indexed) || argc > 4) {
        fprintf(stderr, "Usage: %s [shader-dir] [--auto|--force-fallback] [--indexed]\n", argv[0]);
        return EXIT_FAILURE;
    }
    checkerboard(pixels);
    glfwSetErrorCallback(glfw_error);
    if (!glfwInit() || !glfwVulkanSupported()) {
        fputs("GLFW Vulkan unavailable\n", stderr);
        return EXIT_FAILURE;
    }
    glfwWindowHint(GLFW_CLIENT_API, GLFW_NO_API);
    glfwWindowHint(GLFW_VISIBLE, GLFW_FALSE);
    window = glfwCreateWindow(TARGET_WIDTH, TARGET_HEIGHT, "Hue RHI target test", NULL, NULL);
    if (!window) goto done;
    device.backend = rhi_vulkan_backend();
    device.force_bindful_fallback = (uint32_t)force_fallback;
    device.enable_validation = 1;
    device.log = rhi_log;
    device.log_user = &log;
    device.surface.extensions = glfwGetRequiredInstanceExtensions(&device.surface.extension_count);
    device.surface.create = create_surface;
    device.surface.extent = surface_extent;
    device.surface.user = window;
    if (!device.surface.extensions || !check_result(rhi_init(&device, &rhi), "rhi_init")) goto done;
    if (!check_result(rhi_create_buffer(rhi, &buffer, &draw_data.vertices), "rhi_create_buffer") ||
        !check_result(rhi_create_texture(rhi, &texture, &source_texture), "rhi_create_texture") ||
        !check_result(rhi_create_sampler(rhi, &sampler, &draw_data.sampler), "rhi_create_sampler") ||
        !create_pipeline(rhi, shader_dir, &pipeline) ||
        !check_result(rhi_create_target(rhi, &target_desc, &target, &target_texture),
                      "rhi_create_target")) goto done;
    if (use_indexed && (!check_result(rhi_create_buffer(rhi, &index_desc, &retired_indices), "create retired indices") ||
        !check_result(rhi_destroy_buffer(rhi, retired_indices), "retire indices") ||
        !check_result(rhi_create_buffer(rhi, &index_desc, &gpu_indices), "create indices"))) goto done;
    if (use_indexed && rhi_draw_indexed(rhi, gpu_indices, 6, 1, 0, 1, 0) != RHI_ERROR_INVALID_STATE) goto done;
    printf("mode=%u indexed=%d\n", rhi_is_bindless(rhi), use_indexed);
    draw_data.image = source_texture;

    if (!check_result(rhi_begin_frame(rhi), "rhi_begin_frame") ||
        !check_result(rhi_begin_target(rhi, target, target_clear), "rhi_begin_target") ||
        !draw(rhi, pipeline, draw_data)) goto done;

    draw_data.image = target_texture;
    if (!check_result(rhi_set_pipeline(rhi, pipeline), "rhi_set_pipeline (feedback)") ||
        !check_result(rhi_push_constants(rhi, &draw_data, sizeof(draw_data)),
                      "rhi_push_constants (feedback)")) goto done;
    if (rhi_draw(rhi, 6, 0) != RHI_ERROR_INVALID_STATE) {
        fputs("target feedback draw was not rejected\n", stderr);
        goto done;
    }
    feedback_checked = 1;
    if (!check_result(rhi_end_target(rhi), "rhi_end_target") ||
        !check_result(rhi_begin_target(rhi, target, target_clear), "rhi_begin_target (reuse)") ||
        !draw(rhi, pipeline, (target_draw_t){ draw_data.vertices, source_texture,
                                              draw_data.sampler }) ||
        !check_result(rhi_end_target(rhi), "rhi_end_target (reuse)") ) goto done;
    draw_data.image = rhi_target_texture(rhi, target);
    if (
        !check_result(rhi_begin_pass(rhi, &pass), "rhi_begin_pass") ||
        !draw(rhi, pipeline, draw_data) ||
        !check_result(rhi_end_pass(rhi), "rhi_end_pass") ||
        !check_result(rhi_end_frame(rhi), "rhi_end_frame")) goto done;

    memset(readback_pixels, 0xcd, sizeof(readback_pixels));
    if (!check_result(rhi_target_readback(rhi, target, &readback), "rhi_target_readback")) goto done;
    {
        const uint8_t *center = (const uint8_t *)readback.pixels +
            ((TARGET_HEIGHT / 2u) * readback.row_pitch) + (TARGET_WIDTH / 2u) * 4u;
        uint32_t y, x;
        if (center[3] != 255u || (center[0] == 0u && center[1] == 0u && center[2] == 0u)) {
            fprintf(stderr, "unexpected target pixel: %u %u %u %u\n",
                    center[0], center[1], center[2], center[3]);
            goto done;
        }
        for (y = 0; y < TARGET_HEIGHT; ++y) {
            const uint8_t *row = readback_pixels + y * TARGET_ROW_PITCH;
            for (x = TARGET_WIDTH * 4u; x < TARGET_ROW_PITCH; ++x) {
                if (row[x] != 0xcd) {
                    fputs("target readback overwrote row padding\n", stderr);
                    goto done;
                }
            }
        }
    }
    {
        uint64_t hash = UINT64_C(14695981039346656037);
        for (size_t i=0; i<sizeof readback_pixels; ++i) {hash ^= readback_pixels[i]; hash *= UINT64_C(1099511628211);}
        printf("readback hash=%016llx\n", (unsigned long long)hash);
        rhi_stats_t stats = {0};
        if (rhi_stats(rhi,&stats)!=RHI_OK || stats.draws!=3 || stats.triangles!=(use_indexed?12:6)) goto done;
    }
    if (use_indexed && !check_result(rhi_destroy_buffer(rhi, gpu_indices), "destroy index")) goto done;
    if (rhi_destroy_texture(rhi, target_texture) != RHI_ERROR_INVALID_STATE) {
        fputs("target texture was destroyable while target lived\n", stderr);
        goto done;
    }
    if (!check_result(rhi_destroy_target(rhi, target), "rhi_destroy_target") ||
        rhi_target_texture(rhi, target) != 0 ||
        !check_result(rhi_destroy_pipeline(rhi, pipeline), "rhi_destroy_pipeline") ||
        !check_result(rhi_destroy_sampler(rhi, draw_data.sampler), "rhi_destroy_sampler") ||
        !check_result(rhi_destroy_texture(rhi, source_texture), "rhi_destroy_texture") ||
        !check_result(rhi_destroy_buffer(rhi, draw_data.vertices), "rhi_destroy_buffer")) goto done;
    if (log.validation_error || !feedback_checked) goto done;
    puts("native target regression passed");
    result = EXIT_SUCCESS;

done:
    rhi_shutdown(rhi);
    if (window) glfwDestroyWindow(window);
    glfwTerminate();
    return log.validation_error ? EXIT_FAILURE : result;
}
