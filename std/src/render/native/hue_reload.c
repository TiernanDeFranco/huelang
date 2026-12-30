#include "rhi.h"

#include <stdio.h>
#include <stdlib.h>

struct PipelineState {
    uint32_t depth_test;
    uint32_t alpha_blend;
};

int32_t hue_render_reload_ready(const void *device);
int32_t hue_render_replace_pipeline(void *device, uint32_t *current, uint32_t replacement);

enum {
    RELOAD_VERTEX_BINDLESS,
    RELOAD_FRAGMENT_BINDLESS,
    RELOAD_VERTEX_FALLBACK,
    RELOAD_FRAGMENT_FALLBACK,
    RELOAD_MESH_BINDLESS,
    RELOAD_MESH_FALLBACK,
    RELOAD_STAGE_COUNT,
    RELOAD_HEADER_WORDS = 12,
    RELOAD_MAX_BYTES = 16 * 1024 * 1024,
    RELOAD_SPIRV_HEADER_WORDS = 5
};

static uint32_t reload_le32(const unsigned char *bytes)
{
    return (uint32_t)bytes[0] | ((uint32_t)bytes[1] << 8) |
           ((uint32_t)bytes[2] << 16) | ((uint32_t)bytes[3] << 24);
}

static rhi_result_t reload_read(FILE *file, void *bytes, size_t length)
{
    if (fread(bytes, 1, length, file) == length) return RHI_OK;
    return ferror(file) ? RHI_ERROR_BACKEND : RHI_ERROR_INVALID_ARGUMENT;
}

static int reload_spirv_structure(const uint32_t *words, size_t count)
{
    size_t cursor = RELOAD_SPIRV_HEADER_WORDS;
    if (words[0] != UINT32_C(0x07230203) || !words[3] || words[4])
        return 0;
    while (cursor < count) {
        const uint32_t length = words[cursor] >> 16;
        if (!length || length > count - cursor) return 0;
        cursor += length;
    }
    return 1;
}

static rhi_result_t reload_bindings(FILE *file, uint32_t count, uint32_t push_size,
                                     rhi_auto_bind_t *bindings)
{
    uint32_t i;
    for (i = 0; i < count; ++i) {
        unsigned char bytes[12];
        uint32_t offset, slot, type, previous;
        rhi_result_t result = reload_read(file, bytes, sizeof bytes);
        if (result != RHI_OK) return result;
        offset = reload_le32(bytes);
        slot = reload_le32(bytes + 4);
        type = reload_le32(bytes + 8);
        if (push_size < 4u || (offset & 3u) || offset > push_size - 4u ||
            slot > UINT8_MAX || type > RHI_RESOURCE_SAMPLER)
            return RHI_ERROR_INVALID_ARGUMENT;
        for (previous = 0; previous < i; ++previous)
            if (bindings[previous].slot == slot) return RHI_ERROR_INVALID_ARGUMENT;
        bindings[i] = (rhi_auto_bind_t){offset, (uint8_t)slot, (uint8_t)type};
    }
    return RHI_OK;
}

static rhi_result_t reload_bundle(FILE *file, uint64_t layout_id, rhi_pipeline_desc_t *graphics,
                                  rhi_shader_desc_t *mesh, rhi_auto_bind_t *bindings,
                                  uint32_t **storage)
{
    unsigned char header[RELOAD_HEADER_WORDS * 4u];
    uint32_t counts[RELOAD_STAGE_COUNT];
    uint32_t *stages[RELOAD_STAGE_COUNT];
    uint64_t encoded_id;
    size_t remaining, stage_words = 0, i;
    int trailing_byte;
    rhi_result_t result = reload_read(file, header, sizeof header);
    if (result != RHI_OK) return result;

    encoded_id = reload_le32(header + 4) | ((uint64_t)reload_le32(header + 8) << 32);
    graphics->push_size = reload_le32(header + 12);
    graphics->auto_bind_count = reload_le32(header + 16);
    if (reload_le32(header) != UINT32_C(0x31505348) || encoded_id != layout_id ||
        (graphics->push_size & 3u) || graphics->push_size > RHI_MAX_PUSH_CONSTANTS ||
        graphics->auto_bind_count > RHI_MAX_AUTO_BIND || reload_le32(header + 20))
        return RHI_ERROR_INVALID_ARGUMENT;

    remaining = (RELOAD_MAX_BYTES - sizeof header) / 4u - graphics->auto_bind_count * 3u;
    for (i = 0; i < RELOAD_STAGE_COUNT; ++i) {
        counts[i] = reload_le32(header + 24 + i * 4u);
        if (counts[i] < RELOAD_SPIRV_HEADER_WORDS && (counts[i] || i < RELOAD_MESH_BINDLESS))
            return RHI_ERROR_INVALID_ARGUMENT;
        if (counts[i] > remaining) return RHI_ERROR_LIMIT;
        stage_words += counts[i];
        remaining -= counts[i];
    }
    if ((counts[RELOAD_MESH_BINDLESS] == 0) != (counts[RELOAD_MESH_FALLBACK] == 0))
        return RHI_ERROR_INVALID_ARGUMENT;

    result = reload_bindings(file, graphics->auto_bind_count, graphics->push_size, bindings);
    if (result != RHI_OK) return result;
    graphics->auto_bind = graphics->auto_bind_count ? bindings : NULL;
    *storage = malloc(stage_words * sizeof **storage);
    if (!*storage) return RHI_ERROR_OUT_OF_MEMORY;
    result = reload_read(file, *storage, stage_words * sizeof **storage);
    if (result != RHI_OK) return result;
    trailing_byte = fgetc(file);
    if (trailing_byte != EOF) return RHI_ERROR_INVALID_ARGUMENT;
    if (ferror(file)) return RHI_ERROR_BACKEND;

    /* The file is little endian, even on a host using another byte order. */
    for (i = 0; i < stage_words; ++i)
        (*storage)[i] = reload_le32((const unsigned char *)&(*storage)[i]);
    stage_words = 0;
    for (i = 0; i < RELOAD_STAGE_COUNT; ++i) {
        stages[i] = counts[i] ? *storage + stage_words : NULL;
        if (stages[i] && !reload_spirv_structure(stages[i], counts[i]))
            return RHI_ERROR_INVALID_ARGUMENT;
        stage_words += counts[i];
    }
    graphics->vertex = (rhi_shader_desc_t){
        .bindless_spirv = stages[RELOAD_VERTEX_BINDLESS],
        .bindless_size = counts[RELOAD_VERTEX_BINDLESS] * sizeof **storage,
        .fallback_spirv = stages[RELOAD_VERTEX_FALLBACK],
        .fallback_size = counts[RELOAD_VERTEX_FALLBACK] * sizeof **storage
    };
    graphics->fragment = (rhi_shader_desc_t){
        .bindless_spirv = stages[RELOAD_FRAGMENT_BINDLESS],
        .bindless_size = counts[RELOAD_FRAGMENT_BINDLESS] * sizeof **storage,
        .fallback_spirv = stages[RELOAD_FRAGMENT_FALLBACK],
        .fallback_size = counts[RELOAD_FRAGMENT_FALLBACK] * sizeof **storage
    };
    *mesh = (rhi_shader_desc_t){
        .bindless_spirv = stages[RELOAD_MESH_BINDLESS],
        .bindless_size = counts[RELOAD_MESH_BINDLESS] * sizeof **storage,
        .fallback_spirv = stages[RELOAD_MESH_FALLBACK],
        .fallback_size = counts[RELOAD_MESH_FALLBACK] * sizeof **storage
    };
    return RHI_OK;
}

int32_t hue_render_reload_pipeline(void *device, const char *path, uint64_t layout_id,
                                   const struct PipelineState *state, uint32_t *current)
{
    rhi_pipeline_desc_t graphics = {0};
    rhi_shader_desc_t mesh = {0};
    rhi_auto_bind_t bindings[RHI_MAX_AUTO_BIND];
    uint32_t *storage = NULL;
    rhi_pipeline_t replacement = 0;
    rhi_result_t result;
    FILE *file;

    if (!path || !state || !current) return RHI_ERROR_INVALID_ARGUMENT;
    result = hue_render_reload_ready(device);
    if (result != RHI_OK) return result;
    file = fopen(path, "rb");
    if (!file) return RHI_ERROR_BACKEND;
    result = reload_bundle(file, layout_id, &graphics, &mesh, bindings, &storage);
    if (fclose(file) != 0 && result == RHI_OK) result = RHI_ERROR_BACKEND;
    if (result == RHI_OK) {
        graphics.depth_test = state->depth_test;
        graphics.alpha_blend = state->alpha_blend;
        result = mesh.bindless_size
            ? rhi_create_mesh_pipeline(device, &graphics, &mesh, &replacement)
            : rhi_create_pipeline(device, &graphics, &replacement);
    }
    free(storage);
    if (result != RHI_OK) return result;

    if (!replacement || replacement == *current) return RHI_ERROR_BACKEND;
    result = hue_render_replace_pipeline(device, current, replacement);
    if (result != RHI_OK) (void)rhi_destroy_pipeline(device, replacement);
    return result;
}
