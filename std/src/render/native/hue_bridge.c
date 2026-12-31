#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "metal_artifact_wire.h"

#include <string.h>

struct Capabilities {
    uint32_t bindless, compute, mesh_shaders, timestamps, max_texture_size, max_workgroup_size, max_workgroups, max_mesh_groups, max_buffers, max_textures, max_samplers, max_pipelines, upload_capacity, max_frame_uploads, max_fallback_draws, rgba8_srgb;
    uint64_t local_heap_bytes, local_budget_bytes, local_usage_bytes;
    uint32_t bc_compression;
};

struct Capabilities hue_render_capabilities(void *device)
{
    rhi_capabilities_t value = {0};
    struct Capabilities out;
    (void)rhi_capabilities(device, &value);
    memcpy(&out, &value, sizeof out);
    return out;
}

_Static_assert(sizeof(rhi_cache_identity_t)==88 &&
               offsetof(rhi_cache_identity_t,driver_version)==64 &&
               offsetof(rhi_cache_identity_t,pipeline_cache_uuid)==72,
               "GPU cache identity C ABI");
int32_t hue_render_cache_identity(void *device, rhi_cache_identity_t *out)
{
    return rhi_cache_identity(device, out);
}

struct Stats {
    uint64_t draws, triangles, uploaded_bytes, pipeline_switches, gpu_ns;
    uint32_t uploads, upload_available, descriptor_sets, limit_hits, buffers, textures, samplers, pipelines;
};

struct Stats hue_render_stats(void *device)
{
    rhi_stats_t value = {0};
    struct Stats out;
    (void)rhi_stats(device, &value);
    memcpy(&out, &value, sizeof out);
    return out;
}

int32_t hue_render_marker(void *device, const char *label) { return rhi_marker(device, label); }
int32_t hue_render_name(void *device, uint8_t kind, uint32_t handle, const char *label)
{
    return rhi_name(device, kind, handle, label);
}
uint32_t hue_render_float_word(float value)
{
    uint32_t word;
    memcpy(&word, &value, sizeof word);
    return word;
}

/* C layout of std::render::AutoBind. */
struct AutoBind {
    uint32_t push_offset;
    uint8_t slot;
    uint8_t resource_type;
};

struct PipelineState {
    uint32_t depth_test;
    uint32_t alpha_blend;
};

void hue_render_shutdown(void *device)
{
    rhi_shutdown(device);
}

uint32_t hue_render_is_bindless(void *device)
{
    return rhi_is_bindless(device);
}

int32_t hue_render_create_buffer(void *device, const uint8_t *data, uint64_t size, uint32_t *out)
{
    const rhi_buffer_desc_t desc = { size, data };
    return rhi_create_buffer(device, &desc, out);
}

int32_t hue_render_create_float_buffer(void *device, const float *data, uint64_t count, uint32_t *out)
{
    rhi_buffer_desc_t desc;
    *out = 0;
    if (count > SIZE_MAX / sizeof(*data)) return RHI_ERROR_LIMIT;
    desc.size = count * sizeof(*data);
    desc.data = data;
    return rhi_create_buffer(device, &desc, out);
}

int32_t hue_render_upload_buffer(void *device, const uint8_t *data, uint64_t size, uint32_t *out)
{
    return rhi_upload_buffer(device, data, size, out);
}

int32_t hue_render_update_buffer(void *device,uint32_t buffer,uint64_t offset,const uint8_t *data,uint64_t size)
{
    if(offset>SIZE_MAX||size>SIZE_MAX)return RHI_ERROR_LIMIT;
    return rhi_update_buffer(device,buffer,(size_t)offset,data,(size_t)size);
}

int32_t hue_render_create_texture(void *device, uint32_t width, uint32_t height,
                                  const uint8_t *rgba8, uint64_t size, uint32_t *out)
{
    const rhi_texture_desc_t desc = { width, height, rgba8 };
    *out = 0;
    if (!width || !height || (size_t)width > SIZE_MAX / 4u / height)
        return RHI_ERROR_INVALID_ARGUMENT;
    if ((size_t)width * height * 4u != size) return RHI_ERROR_INVALID_ARGUMENT;
    return rhi_create_texture(device, &desc, out);
}

int32_t hue_render_create_texture_chain(void *device, uint32_t width, uint32_t height,
                                        uint32_t format, uint32_t levels, const uint8_t *data,
                                        uint64_t size, uint32_t *out)
{
#if SIZE_MAX < UINT64_MAX
    if (size > SIZE_MAX) {
        *out = 0;
        return RHI_ERROR_LIMIT;
    }
#endif
    return rhi_create_texture_chain(device, width, height, format, levels, data, (size_t)size, out);
}

int32_t hue_render_create_sampler(void *device, uint32_t filter, uint32_t address, uint32_t *out)
{
    const rhi_sampler_desc_t desc = { filter, address };
    return rhi_create_sampler(device, &desc, out);
}

static int32_t hue_render_pipeline(void *device, rhi_pipeline_desc_t *desc,
                                   const struct AutoBind *bindings, uint64_t binding_count, uint32_t *out)
{
    rhi_auto_bind_t reflected[RHI_MAX_AUTO_BIND];
    uint32_t i;
    *out = 0;
    if (binding_count > RHI_MAX_AUTO_BIND) return RHI_ERROR_LIMIT;
    for (i = 0; i < binding_count; ++i) {
        reflected[i].push_offset = bindings[i].push_offset;
        reflected[i].slot = bindings[i].slot;
        reflected[i].resource_type = bindings[i].resource_type;
    }
    desc->auto_bind = reflected;
    desc->auto_bind_count = (uint32_t)binding_count;
    return rhi_create_pipeline(device, desc, out);
}

int32_t hue_render_create_pipeline_with_state(
    void *device, const uint32_t *vertex, uint64_t vertex_count,
    const uint32_t *fragment, uint64_t fragment_count,
    const uint32_t *fallback_vertex, uint64_t fallback_vertex_count,
    const uint32_t *fallback_fragment, uint64_t fallback_fragment_count,
    const struct AutoBind *bindings, uint64_t binding_count, uint32_t push_size,
    const struct PipelineState *state, uint32_t *out)
{
    rhi_pipeline_desc_t desc = {0};
    *out = 0;
    if (vertex_count > SIZE_MAX / sizeof(*vertex) ||
        fragment_count > SIZE_MAX / sizeof(*fragment) ||
        fallback_vertex_count > SIZE_MAX / sizeof(*fallback_vertex) ||
        fallback_fragment_count > SIZE_MAX / sizeof(*fallback_fragment))
        return RHI_ERROR_LIMIT;
    // Metal imports reuse the ordinary generated Program/pipeline macro, but
    // these self-identifying packets contain offline native bytecode, not SPIR-V.
    if (fallback_vertex_count && fallback_vertex && fallback_vertex[0] == HUE_METAL_DIRECT_MAGIC) {
        rhi_metal_shader_t vs,fs;
        if(!hue_metal_parse_stage(fallback_vertex,(size_t)fallback_vertex_count,HUE_METAL_DIRECT_MAGIC,&vs)||
           !hue_metal_parse_stage(fallback_fragment,(size_t)fallback_fragment_count,HUE_METAL_DIRECT_MAGIC,&fs)||
           !hue_metal_attach_native(&vs,vertex,(size_t)vertex_count)||
           !hue_metal_attach_native(&fs,fragment,(size_t)fragment_count)||
           vs.draw_size!=push_size||fs.draw_size!=push_size)return RHI_ERROR_INVALID_ARGUMENT;
        desc.vertex.backend_data=&vs;desc.vertex.backend_data_size=sizeof(vs);
        desc.fragment.backend_data=&fs;desc.fragment.backend_data_size=sizeof(fs);
        desc.push_size=push_size;desc.depth_test=state->depth_test;desc.alpha_blend=state->alpha_blend;
        return hue_render_pipeline(device,&desc,bindings,binding_count,out);
    }
    desc.vertex.bindless_spirv = vertex_count ? vertex : NULL;
    desc.vertex.bindless_size = vertex_count * sizeof(*vertex);
    desc.fragment.bindless_spirv = fragment_count ? fragment : NULL;
    desc.fragment.bindless_size = fragment_count * sizeof(*fragment);
    desc.vertex.fallback_spirv = fallback_vertex_count ? fallback_vertex : NULL;
    desc.vertex.fallback_size = fallback_vertex_count * sizeof(*fallback_vertex);
    desc.fragment.fallback_spirv = fallback_fragment_count ? fallback_fragment : NULL;
    desc.fragment.fallback_size = fallback_fragment_count * sizeof(*fallback_fragment);
    desc.push_size = push_size;
    desc.depth_test = state->depth_test;
    desc.alpha_blend = state->alpha_blend;
    return hue_render_pipeline(device, &desc, bindings, binding_count, out);
}

static int32_t hue_render_raster_pipeline_common(
    void *device, const uint32_t *vertex, uint64_t vertex_count,
    const uint32_t *fragment, uint64_t fragment_count,
    const uint32_t *fallback_vertex, uint64_t fallback_vertex_count,
    const uint32_t *fallback_fragment, uint64_t fallback_fragment_count,
    const struct AutoBind *bindings, uint64_t binding_count, uint32_t push_size,
    const rhi_raster_state_t *state, uint32_t format, uint32_t *out)
{
    rhi_pipeline_desc_t desc = {0};
    rhi_auto_bind_t rows[RHI_MAX_AUTO_BIND];
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = 0;
    if (binding_count > RHI_MAX_AUTO_BIND || vertex_count > SIZE_MAX / sizeof(*vertex) ||
        fragment_count > SIZE_MAX / sizeof(*fragment) ||
        fallback_vertex_count > SIZE_MAX / sizeof(*fallback_vertex) ||
        fallback_fragment_count > SIZE_MAX / sizeof(*fallback_fragment)) return RHI_ERROR_LIMIT;
    if (binding_count && !bindings) return RHI_ERROR_INVALID_ARGUMENT;
    for (uint32_t i = 0; i < binding_count; ++i)
        rows[i] = (rhi_auto_bind_t){bindings[i].push_offset, bindings[i].slot, bindings[i].resource_type};
    rhi_metal_shader_t vs,fs;
    if(fallback_vertex_count&&fallback_vertex&&fallback_vertex[0]==HUE_METAL_DIRECT_MAGIC){
        if(!hue_metal_parse_stage(fallback_vertex,(size_t)fallback_vertex_count,HUE_METAL_DIRECT_MAGIC,&vs)||
           !hue_metal_parse_stage(fallback_fragment,(size_t)fallback_fragment_count,HUE_METAL_DIRECT_MAGIC,&fs)||
           !hue_metal_attach_native(&vs,vertex,(size_t)vertex_count)||
           !hue_metal_attach_native(&fs,fragment,(size_t)fragment_count)||
           vs.draw_size!=push_size||fs.draw_size!=push_size)return RHI_ERROR_INVALID_ARGUMENT;
        desc.vertex.backend_data=&vs;desc.vertex.backend_data_size=sizeof(vs);
        desc.fragment.backend_data=&fs;desc.fragment.backend_data_size=sizeof(fs);
    }else{
    desc.vertex.bindless_spirv = vertex_count ? vertex : NULL;
    desc.vertex.bindless_size = vertex_count * sizeof(*vertex);
    desc.fragment.bindless_spirv = fragment_count ? fragment : NULL;
    desc.fragment.bindless_size = fragment_count * sizeof(*fragment);
    desc.vertex.fallback_spirv = fallback_vertex_count ? fallback_vertex : NULL;
    desc.vertex.fallback_size = fallback_vertex_count * sizeof(*fallback_vertex);
    desc.fragment.fallback_spirv = fallback_fragment_count ? fallback_fragment : NULL;
    desc.fragment.fallback_size = fallback_fragment_count * sizeof(*fallback_fragment);
    }
    desc.push_size = push_size;
    desc.auto_bind = rows;
    desc.auto_bind_count = (uint32_t)binding_count;
    return format==UINT32_MAX?rhi_create_raster_pipeline(device,&desc,state,out):
        rhi_create_target_raster_pipeline(device,&desc,state,format,out);
}
int32_t hue_render_create_raster_pipeline(
    void *device, const uint32_t *vertex, uint64_t vertex_count,
    const uint32_t *fragment, uint64_t fragment_count,
    const uint32_t *fallback_vertex, uint64_t fallback_vertex_count,
    const uint32_t *fallback_fragment, uint64_t fallback_fragment_count,
    const struct AutoBind *bindings, uint64_t binding_count, uint32_t push_size,
    const rhi_raster_state_t *state, uint32_t *out)
{
    return hue_render_raster_pipeline_common(device,vertex,vertex_count,fragment,fragment_count,
        fallback_vertex,fallback_vertex_count,fallback_fragment,fallback_fragment_count,
        bindings,binding_count,push_size,state,UINT32_MAX,out);
}
int32_t hue_render_create_target_raster_pipeline(
    void *device, const uint32_t *vertex, uint64_t vertex_count,
    const uint32_t *fragment, uint64_t fragment_count,
    const uint32_t *fallback_vertex, uint64_t fallback_vertex_count,
    const uint32_t *fallback_fragment, uint64_t fallback_fragment_count,
    const struct AutoBind *bindings, uint64_t binding_count, uint32_t push_size,
    const rhi_raster_state_t *state, uint32_t format, uint32_t *out)
{
    if(format>RHI_TARGET_FORMAT_DEPTH_ONLY_D32){if(out)*out=0;return RHI_ERROR_INVALID_ARGUMENT;}
    return hue_render_raster_pipeline_common(device,vertex,vertex_count,fragment,fragment_count,
        fallback_vertex,fallback_vertex_count,fallback_fragment,fallback_fragment_count,
        bindings,binding_count,push_size,state,format,out);
}

int32_t hue_render_create_pipeline(void *device,
                                   const uint32_t *vertex, uint64_t vertex_count,
                                   const uint32_t *fragment, uint64_t fragment_count,
                                   const uint32_t *fallback_vertex, uint64_t fallback_vertex_count,
                                   const uint32_t *fallback_fragment, uint64_t fallback_fragment_count,
                                   const struct AutoBind *bindings, uint64_t binding_count,
                                   uint32_t push_size, uint32_t *out)
{
    const struct PipelineState state = {0};
    return hue_render_create_pipeline_with_state(
        device, vertex, vertex_count, fragment, fragment_count,
        fallback_vertex, fallback_vertex_count, fallback_fragment, fallback_fragment_count,
        bindings, binding_count, push_size, &state, out);
}

int32_t hue_render_create_backend_pipeline(void *device,
                                           const uint8_t *vertex, uint64_t vertex_size,
                                           const uint8_t *fragment, uint64_t fragment_size,
                                           const struct AutoBind *bindings, uint64_t binding_count,
                                           uint32_t push_size, uint32_t *out)
{
    rhi_pipeline_desc_t desc = {0};
    desc.vertex.backend_data = vertex_size ? vertex : NULL;
    desc.vertex.backend_data_size = vertex_size;
    desc.fragment.backend_data = fragment_size ? fragment : NULL;
    desc.fragment.backend_data_size = fragment_size;
    desc.push_size = push_size;
    return hue_render_pipeline(device, &desc, bindings, binding_count, out);
}

int32_t hue_render_destroy_buffer(void *device, uint32_t buffer)
{
    return rhi_destroy_buffer(device, buffer);
}

int32_t hue_render_destroy_texture(void *device, uint32_t texture)
{
    return rhi_destroy_texture(device, texture);
}

int32_t hue_render_destroy_sampler(void *device, uint32_t sampler)
{
    return rhi_destroy_sampler(device, sampler);
}

int32_t hue_render_destroy_pipeline(void *device, uint32_t pipeline)
{
    return rhi_destroy_pipeline(device, pipeline);
}

int32_t hue_render_begin_frame(void *device)
{
    return rhi_begin_frame(device);
}

int32_t hue_render_begin_pass(void *device, float red, float green, float blue, float alpha)
{
    const rhi_pass_desc_t desc = { { red, green, blue, alpha } };
    return rhi_begin_pass(device, &desc);
}

int32_t hue_render_set_pipeline(void *device, uint32_t pipeline)
{
    return rhi_set_pipeline(device, pipeline);
}

int32_t hue_render_push_constants(void *device, const uint32_t *words, uint64_t count)
{
    if (count > RHI_MAX_PUSH_CONSTANTS / sizeof(*words)) return RHI_ERROR_LIMIT;
    return rhi_push_constants(device, words, (uint32_t)(count * sizeof(*words)));
}

int32_t hue_render_draw(void *device, uint32_t vertex_count, uint32_t first_vertex)
{
    return rhi_draw(device, vertex_count, first_vertex);
}

int32_t hue_render_end_pass(void *device)
{
    return rhi_end_pass(device);
}

int32_t hue_render_end_frame(void *device)
{
    return rhi_end_frame(device);
}

int32_t hue_render_draw_mesh(void *device, uint32_t groups, uint32_t fallback_vertices)
{
    return rhi_draw_mesh(device, groups, fallback_vertices);
}

int32_t hue_render_create_mesh(
    void *device, const uint32_t *vert, uint64_t nv, const uint32_t *frag, uint64_t nf,
    const uint32_t *v_alt, uint64_t nva, const uint32_t *f_alt, uint64_t nfa,
    const uint32_t *mesh, uint64_t nm, const uint32_t *m_alt, uint64_t nma,
    const struct AutoBind *bindings, uint64_t count, uint32_t size,
    const struct PipelineState *state, uint32_t *out)
{
    rhi_pipeline_desc_t graphics = {0};
    rhi_shader_desc_t stage = {0};
    rhi_auto_bind_t rows[RHI_MAX_AUTO_BIND];
    uint32_t i;
    *out = 0;
    if (count > RHI_MAX_AUTO_BIND || nv > SIZE_MAX / 4 || nf > SIZE_MAX / 4 ||
        nva > SIZE_MAX / 4 || nfa > SIZE_MAX / 4 || nm > SIZE_MAX / 4 || nma > SIZE_MAX / 4)
        return RHI_ERROR_LIMIT;
    for (i = 0; i < count; ++i)
        rows[i] = (rhi_auto_bind_t){bindings[i].push_offset, bindings[i].slot, bindings[i].resource_type};
    graphics.vertex = (rhi_shader_desc_t){.bindless_spirv = vert, .bindless_size = nv * 4,
        .fallback_spirv = v_alt, .fallback_size = nva * 4};
    graphics.fragment = (rhi_shader_desc_t){.bindless_spirv = frag, .bindless_size = nf * 4,
        .fallback_spirv = f_alt, .fallback_size = nfa * 4};
    stage = (rhi_shader_desc_t){.bindless_spirv = mesh, .bindless_size = nm * 4,
        .fallback_spirv = m_alt, .fallback_size = nma * 4};
    graphics.depth_test = state->depth_test;
    graphics.alpha_blend = state->alpha_blend;
    graphics.auto_bind = rows;
    graphics.auto_bind_count = (uint32_t)count;
    graphics.push_size = size;
    return rhi_create_mesh_pipeline(device, &graphics, &stage, out);
}

int32_t hue_render_reload_ready(const void *device)
{
    const rhi_t *rhi = device;
    const rhi_backend_ext_t *ext;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    ext = rhi_extensions(rhi);
    if (!ext || !ext->pipeline_live) return RHI_ERROR_UNSUPPORTED;
    if (rhi->backend->abi_version >= RHI_BACKEND_FILE_RELOAD_ABI_VERSION &&
        !ext->spirv_file_reload) return RHI_ERROR_UNSUPPORTED;
    return RHI_OK;
}

int32_t hue_render_replace_pipeline(void *device, uint32_t *current, uint32_t replacement)
{
    rhi_t *rhi = device;
    int32_t result;
    if (!rhi || !current || !replacement || replacement == *current) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!rhi_extensions(rhi) || !rhi_extensions(rhi)->pipeline_live)
        return RHI_ERROR_UNSUPPORTED;
    if (!rhi_extensions(rhi)->pipeline_live(rhi->state, replacement)) return RHI_ERROR_INVALID_HANDLE;
    result = *current ? rhi_destroy_pipeline(rhi, *current) : RHI_OK;
    if (result == RHI_OK) *current = replacement;
    return result;
}

int32_t hue_render_create_index_buffer(void *device, const uint32_t *indices, uint64_t count, uint32_t *out)
{
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = 0;
    if (!indices || !count || count > SIZE_MAX / sizeof(*indices)) return RHI_ERROR_INVALID_ARGUMENT;
    const rhi_buffer_desc_t desc = {(size_t)count * sizeof(*indices), indices};
    return rhi_create_buffer(device, &desc, out);
}

int32_t hue_render_draw_indexed(void *device, uint32_t indices, uint32_t count, uint32_t first,
                                int32_t base_vertex, uint32_t instances, uint32_t first_instance)
{
    return rhi_draw_indexed(device, indices, count, first, base_vertex, instances, first_instance);
}

/* Native bytecode pipeline with explicit raster state. The backend owns the
 * bytecode for the call and performs no runtime shader compilation. */
int32_t hue_render_create_native_raster_pipeline(
    void *device, const uint32_t *vertex, uint64_t vertex_words,
    const uint32_t *fragment, uint64_t fragment_words,
    const struct AutoBind *bindings, uint64_t count, uint32_t push_size,
    const rhi_raster_state_t *state, uint32_t format, uint32_t *out)
{
    rhi_pipeline_desc_t desc = {0};
    rhi_auto_bind_t reflected[RHI_MAX_AUTO_BIND];
    rhi_raster_state_t raster;
    uint32_t i;

    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = 0;
    if (!vertex || !fragment || !vertex_words || !fragment_words ||
        vertex_words > SIZE_MAX / 4 || fragment_words > SIZE_MAX / 4 ||
        count > RHI_MAX_AUTO_BIND || (count && !bindings) || !state)
        return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < count; ++i)
        reflected[i] = (rhi_auto_bind_t){bindings[i].push_offset,
                                         bindings[i].slot,
                                         bindings[i].resource_type};
    desc.vertex.backend_data = vertex;
    desc.vertex.backend_data_size = (size_t)vertex_words * 4;
    desc.fragment.backend_data = fragment;
    desc.fragment.backend_data_size = (size_t)fragment_words * 4;
    desc.auto_bind = reflected;
    desc.auto_bind_count = (uint32_t)count;
    desc.push_size = push_size;
    memcpy(&raster, state, sizeof raster);
    return format == UINT32_MAX
        ? rhi_create_raster_pipeline(device, &desc, &raster, out)
        : rhi_create_target_raster_pipeline(device, &desc, &raster, format, out);
}

/* Whole-buffer indexed submission. Keep in the RHI translation unit. */
int32_t hue_render_indexed_submit(void *device, const uint32_t *words, uint64_t word_count,
                                  uint32_t indices, uint32_t index_count, uint32_t instance_count)
{
    if (word_count > (uint64_t)(RHI_MAX_PUSH_CONSTANTS / sizeof(*words)))
        return RHI_ERROR_LIMIT;

    rhi_result_t result = rhi_push_constants(device, words,
                                             (uint32_t)(word_count * sizeof(*words)));
    if (result != RHI_OK)
        return result;

    /* Successful push establishes a live device, recording pass and bound
       pipeline. A backend push cannot end that pass. rhi_init admits only
       known ABIs. Index range and handle lifetime remain backend-owned. */
    rhi_t *rhi = device;
    if (!indices || !index_count || !instance_count) return RHI_ERROR_INVALID_ARGUMENT;
    const rhi_backend_ext_t *ext = (const rhi_backend_ext_t *)rhi->backend;
    if (rhi->backend->abi_version < RHI_BACKEND_INDEXED_ABI_VERSION || !ext->draw_indexed)
        return RHI_ERROR_UNSUPPORTED;
    result = ext->draw_indexed(rhi->state, indices, index_count, 0, 0, instance_count, 0);
    if (result == RHI_OK) {
        ++rhi->stats.draws;
        rhi->stats.triangles += (uint64_t)(index_count / 3u) * instance_count;
    } else if (result == RHI_ERROR_LIMIT) ++rhi->stats.limit_hits;
    return result;
}

int32_t hue_render_prepare_compacted_draw(void *device,uint32_t indices,uint32_t count,
    uint32_t first,int32_t base_vertex,uint32_t capacity,uint32_t *out)
{
    return rhi_prepare_compacted_draw(device,indices,count,first,base_vertex,capacity,out);
}
int32_t hue_render_draw_indexed_compacted(void *device,uint32_t plan,uint32_t visible_push_offset)
{
    return rhi_draw_indexed_compacted(device,plan,visible_push_offset);
}
int32_t hue_render_destroy_compacted_draw(void *device,uint32_t plan)
{
    return rhi_destroy_compacted_draw(device,plan);
}
