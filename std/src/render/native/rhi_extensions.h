/* Included in the RHI implementation. No extension callbacks are required. */
#include "rhi_texture_chain.h"
#include "rhi_resident_packet.h"

const rhi_backend_ext_t *rhi_extensions(const rhi_t *rhi)
{
    return rhi && rhi->backend &&
           (rhi->backend->abi_version == RHI_BACKEND_LEGACY_EXT_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_TEXTURE_CHAIN_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_INDEXED_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_EXT_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_BUFFER_UPDATE_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_TARGET_FORMAT_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_FILE_RELOAD_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION ||
            rhi->backend->abi_version == RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION)
        ? (const rhi_backend_ext_t *)rhi->backend : NULL;
}

rhi_result_t rhi_create_texture_chain(rhi_t *rhi, uint32_t width, uint32_t height,
                                      uint32_t format, uint32_t levels, const void *data,
                                      size_t size, rhi_texture_t *out)
{
    const rhi_backend_ext_t *ext;
    rhi_result_t result;
    size_t required;
    if (out) *out = 0;
    if (!rhi || !out || !data) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    result = rhi_texture_chain_layout(width, height, format, levels, NULL, &required);
    if (result != RHI_OK) return result;
    if (size != required) return RHI_ERROR_INVALID_ARGUMENT;
    if (format == RHI_TEXTURE_RGBA8_SRGB && levels == 1u) {
        const rhi_texture_desc_t desc = {width, height, data};
        return rhi_create_texture(rhi, &desc, out);
    }
    ext = rhi_extensions(rhi);
    if (!ext || rhi->backend->abi_version < RHI_BACKEND_TEXTURE_CHAIN_ABI_VERSION || !ext->texture_chain)
        return RHI_ERROR_UNSUPPORTED;
    return ext->texture_chain(rhi->state, width, height, format, levels, data, size, out);
}

rhi_result_t rhi_capabilities(const rhi_t *rhi, rhi_capabilities_t *out)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = (rhi_capabilities_t){0};
    out->bindless = rhi_is_bindless(rhi);
    if (ext && ext->capabilities) ext->capabilities(rhi->state, out);
    return RHI_OK;
}

rhi_result_t rhi_cache_identity(const rhi_t *rhi, rhi_cache_identity_t *out)
{
    rhi_cache_identity_t value = {0};
    const rhi_backend_ext_t *ext;
    rhi_result_t result;
    uint32_t uuid_nonzero = 0, i;
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = (rhi_cache_identity_t){0};
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    ext = rhi_extensions(rhi);
    if (!ext || rhi->backend->abi_version < RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION ||
        !ext->cache_identity) return RHI_ERROR_UNSUPPORTED;
    result = ext->cache_identity(rhi->state, &value);
    if (result != RHI_OK) return result;
    for (i = 0; i < sizeof value.pipeline_cache_uuid; ++i)
        uuid_nonzero |= value.pipeline_cache_uuid[i];
    if (value.schema != RHI_CACHE_IDENTITY_SCHEMA || !value.vendor_id || !value.device_id ||
        !value.api_version || !value.driver_version || !value.driver_implementation ||
        value.reserved || value.bindless > 1u || value.bindless != rhi_is_bindless(rhi) ||
        (value.feature_flags & ~(RHI_CACHE_FEATURE_COMPUTE | RHI_CACHE_FEATURE_MESH | RHI_CACHE_FEATURE_BC)))
        return RHI_ERROR_UNSUPPORTED;
    if (value.backend == RHI_CACHE_IDENTITY_VULKAN) {
        if (!uuid_nonzero || !value.driver_conformance || value.subsystem_id ||
            value.revision || value.feature_level || value.shader_model ||
            value.binding_tier || value.node_count) return RHI_ERROR_UNSUPPORTED;
    } else if (value.backend == RHI_CACHE_IDENTITY_D3D12) {
        if (uuid_nonzero || value.driver_conformance || !value.feature_level ||
            !value.shader_model || !value.binding_tier || !value.node_count ||
            !value.bindless || (value.feature_flags & ~RHI_CACHE_FEATURE_COMPUTE)) return RHI_ERROR_UNSUPPORTED;
    } else return RHI_ERROR_UNSUPPORTED;
    *out = value;
    return RHI_OK;
}

rhi_result_t rhi_stats(const rhi_t *rhi, rhi_stats_t *out)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = rhi->stats;
    if (ext && ext->stats) ext->stats(rhi->state, out);
    return RHI_OK;
}

rhi_result_t rhi_update_buffer(rhi_t *rhi,rhi_buffer_t handle,size_t offset,const void *data,size_t size)
{
    const rhi_backend_ext_t *ext=rhi_extensions(rhi);
    if(!rhi||!data||!size||(offset&3u)||(size&3u))return RHI_ERROR_INVALID_ARGUMENT;
    if(rhi->recording!=RHI_STATE_FRAME)return RHI_ERROR_INVALID_STATE;
    if(!ext||rhi->backend->abi_version<RHI_BACKEND_BUFFER_UPDATE_ABI_VERSION||!ext->update_buffer)
        return RHI_ERROR_UNSUPPORTED;
    rhi_result_t result=ext->update_buffer(rhi->state,handle,offset,data,size);
    if(result==RHI_OK){rhi->stats.uploaded_bytes+=size;++rhi->stats.uploads;}
    else if(result==RHI_ERROR_LIMIT)++rhi->stats.limit_hits;
    return result;
}

rhi_result_t rhi_name(rhi_t *rhi, uint32_t type, uint32_t handle, const char *name)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !name || !handle || type > RHI_RESOURCE_PIPELINE) return RHI_ERROR_INVALID_ARGUMENT;
    if (!ext || !ext->name) return RHI_ERROR_UNSUPPORTED;
    return ext->name(rhi->state, type, handle, name);
}

rhi_result_t rhi_marker(rhi_t *rhi, const char *name)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !name) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording == RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!ext || !ext->marker) return RHI_ERROR_UNSUPPORTED;
    return ext->marker(rhi->state, name);
}

/* One input and one output u32 per invocation. Idle-only synchronous dispatch
 * permits a bounded mapped pair of buffers to be reused without allocating. */
rhi_result_t rhi_create_compute(rhi_t *rhi, const uint32_t *words, size_t bytes,
                                uint32_t width, uint32_t capacity, uint32_t *out)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (out) *out = 0;
    if (!rhi || !words || bytes < 20 || (bytes & 3u) || !width || !capacity || !out)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!ext || !ext->compute_create || !ext->compute_run || !ext->compute_destroy)
        return RHI_ERROR_UNSUPPORTED;
    return ext->compute_create(rhi->state, words, bytes, width, capacity, out);
}

rhi_result_t rhi_run_compute(rhi_t *rhi, uint32_t handle, const uint32_t *in, uint32_t *out,
                             uint32_t count)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !handle || (count && (!in || !out))) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!ext || !ext->compute_run) return RHI_ERROR_UNSUPPORTED;
    return ext->compute_run(rhi->state, handle, in, out, count);
}

rhi_result_t rhi_destroy_compute(rhi_t *rhi, uint32_t handle)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (!rhi || !handle) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!ext || !ext->compute_destroy) return RHI_ERROR_UNSUPPORTED;
    return ext->compute_destroy(rhi->state, handle);
}

/* Never read the appended pointer on an older exact-sized ext table.
 * A nested table with unknown version is rejected before reading callbacks. */
static const rhi_resident_compute_backend_t *rhi_resident_ops(const rhi_t *rhi)
{
    const rhi_backend_ext_t *ext=rhi_extensions(rhi);
    const rhi_resident_compute_backend_t *ops;
    if(!ext||(rhi->backend->abi_version!=RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION&&
             rhi->backend->abi_version!=RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION))return NULL;
    ops=ext->resident_compute;
    if(!ops||ops->abi_version!=RHI_RESIDENT_COMPUTE_TABLE_VERSION)return NULL;
    return ops->limits&&ops->create_storage&&ops->create_pipeline&&ops->dispatch&&ops->destroy_pipeline?ops:NULL;
}

rhi_result_t rhi_resident_limits(const rhi_t *rhi,rhi_resident_limits_t *out)
{
    const rhi_resident_compute_backend_t *ops;
    rhi_resident_limits_t limits={0};
    rhi_result_t rc;
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    *out=(rhi_resident_limits_t){0};
    if(!rhi)return RHI_ERROR_INVALID_ARGUMENT;
    if(!(ops=rhi_resident_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    rc=ops->limits(rhi->state,&limits);
    if(rc!=RHI_OK)return rc;
    if(!limits.max_bindings||limits.max_bindings>RHI_RESIDENT_MAX_BINDINGS||
       !limits.max_storage_bytes||limits.max_storage_bytes>RHI_RESIDENT_MAX_STORAGE_BYTES||
       (limits.max_storage_bytes&3u)||
       !limits.max_workgroup_size||limits.max_workgroup_size>RHI_RESIDENT_MAX_WORKGROUP_SIZE||
       !limits.max_workgroups||limits.max_workgroups>RHI_RESIDENT_MAX_GROUPS||
       !limits.max_pipelines||limits.max_pipelines>RHI_HANDLE_SLOT_MASK+1u||
       !limits.max_dispatches_per_frame)return RHI_ERROR_UNSUPPORTED;
    *out=limits;return RHI_OK;
}

rhi_result_t rhi_create_resident_storage(rhi_t *rhi,const rhi_storage_desc_t *desc,rhi_buffer_t *out)
{
    const rhi_resident_compute_backend_t *ops;
    rhi_buffer_t handle=0;
    rhi_result_t rc;
    if(out)*out=0;
    if(!rhi||!desc||!out||!desc->size||(desc->size&3u)||
       (desc->access!=RHI_STORAGE_READ&&desc->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE)))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(desc->size>RHI_RESIDENT_MAX_STORAGE_BYTES)return RHI_ERROR_LIMIT;
    if(rhi->recording!=RHI_STATE_IDLE)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_resident_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    rc=ops->create_storage(rhi->state,desc,&handle);
    if(rc!=RHI_OK)return rc;
    if(!handle)return RHI_ERROR_BACKEND;
    *out=handle;return RHI_OK;
}

rhi_result_t rhi_create_resident_pipeline(rhi_t *rhi,const uint32_t *words,size_t bytes,rhi_pipeline_t *out)
{
    const rhi_resident_compute_backend_t *ops;
    rhi_resident_packet_t packet;
    rhi_pipeline_t handle=0;
    rhi_result_t rc;
    if(out)*out=0;
    if(!rhi||!words||!out||bytes<32u||(bytes&3u))return RHI_ERROR_INVALID_ARGUMENT;
    if(rhi->recording!=RHI_STATE_IDLE)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_resident_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    if((rc=rhi_resident_parse_packet(words,bytes,&packet))!=RHI_OK)return rc;
    rc=ops->create_pipeline(rhi->state,words,bytes,&handle);
    if(rc!=RHI_OK)return rc;
    if(!handle)return RHI_ERROR_BACKEND;
    *out=handle;return RHI_OK;
}

rhi_result_t rhi_dispatch_resident(rhi_t *rhi,rhi_pipeline_t pipeline,const rhi_buffer_t *bindings,
                                   uint32_t count,uint32_t groups_x)
{
    const rhi_resident_compute_backend_t *ops;
    uint32_t i;
    if(!rhi||!pipeline||!bindings||((uintptr_t)bindings&3u)||!count||!groups_x)return RHI_ERROR_INVALID_ARGUMENT;
    if(count>RHI_RESIDENT_MAX_BINDINGS||groups_x>RHI_RESIDENT_MAX_GROUPS)return RHI_ERROR_LIMIT;
    for(i=0;i<count;++i)if(!bindings[i])return RHI_ERROR_INVALID_HANDLE;
    if(rhi->recording!=RHI_STATE_FRAME)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_resident_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    /* The selected pipeline owns typed roles; the backend checks exact
     * binding count, aliasing, ownership, group count and resource hazards. */
    return ops->dispatch(rhi->state,pipeline,bindings,count,groups_x);
}

rhi_result_t rhi_destroy_resident_pipeline(rhi_t *rhi,rhi_pipeline_t pipeline)
{
    const rhi_resident_compute_backend_t *ops;
    if(!rhi||!pipeline)return RHI_ERROR_INVALID_ARGUMENT;
    if(rhi->recording!=RHI_STATE_IDLE)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_resident_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    return ops->destroy_pipeline(rhi->state,pipeline);
}

rhi_result_t rhi_create_mesh_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *graphics,
                                      const rhi_shader_desc_t *mesh, rhi_pipeline_t *out)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    if (out) *out = 0;
    if (!rhi || !graphics || !out) return RHI_ERROR_INVALID_ARGUMENT;
    if (mesh && ext && ext->mesh_create && ext->mesh_draw) {
        rhi_pipeline_desc_t pipeline = *graphics;
        rhi_result_t result;
        pipeline.vertex = *mesh;
        result = rhi_build_pipeline(rhi, &pipeline, out, 1, NULL, UINT32_MAX);
        if (result != RHI_ERROR_UNSUPPORTED) return result;
    }
    return rhi_create_pipeline(rhi, graphics, out);
}

rhi_result_t rhi_draw_mesh(rhi_t *rhi, uint32_t groups, uint32_t fallback_vertices)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    rhi_result_t result;
    if (!rhi || !groups || !fallback_vertices) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS || !rhi->pipeline_bound) return RHI_ERROR_INVALID_STATE;
    if (!ext || !ext->mesh_draw || !ext->mesh_create) return rhi_draw(rhi, fallback_vertices, 0);
    result = ext->mesh_draw(rhi->state, groups, fallback_vertices);
    if (result == RHI_OK) {
        ++rhi->stats.draws;
        rhi->stats.triangles += fallback_vertices / 3u;
    } else if (result == RHI_ERROR_LIMIT) ++rhi->stats.limit_hits;
    return result;
}

rhi_result_t rhi_draw_indexed(rhi_t *rhi, rhi_buffer_t indices, uint32_t index_count,
                              uint32_t first_index, int32_t base_vertex,
                              uint32_t instance_count, uint32_t first_instance)
{
    const rhi_backend_ext_t *ext = rhi_extensions(rhi);
    rhi_result_t result;
    if (!rhi || !indices || !index_count || !instance_count)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS || !rhi->pipeline_bound)
        return RHI_ERROR_INVALID_STATE;
    if (!ext || rhi->backend->abi_version < RHI_BACKEND_INDEXED_ABI_VERSION || !ext->draw_indexed)
        return RHI_ERROR_UNSUPPORTED;
    result = ext->draw_indexed(rhi->state, indices, index_count, first_index,
                               base_vertex, instance_count, first_instance);
    if (result == RHI_OK) {
        ++rhi->stats.draws;
        rhi->stats.triangles += (uint64_t)(index_count / 3u) * instance_count;
    } else if (result == RHI_ERROR_LIMIT) ++rhi->stats.limit_hits;
    return result;
}

/* Version guard precedes every read of appended fields, including the nested
 * callbacks. The provider owns all plan/resource and epoch checks. */
static const rhi_compacted_draw_backend_t *rhi_compacted_ops(const rhi_t *rhi)
{
    const rhi_backend_ext_t *ext=rhi_extensions(rhi);
    const rhi_compacted_draw_backend_t *ops;
    if(!ext||rhi->backend->abi_version!=RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION)return NULL;
    ops=ext->compacted_draw;
    if(!ops||ops->abi_version!=RHI_COMPACTED_DRAW_TABLE_VERSION)return NULL;
    return ops->limits&&ops->prepare&&ops->compact&&ops->draw&&ops->destroy?ops:NULL;
}
rhi_result_t rhi_compaction_limits(const rhi_t *rhi,rhi_compaction_limits_t *out)
{
    const rhi_compacted_draw_backend_t *ops;
    rhi_compaction_limits_t limits={0};
    rhi_result_t rc;
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    *out=(rhi_compaction_limits_t){0};
    if(!rhi)return RHI_ERROR_INVALID_ARGUMENT;
    if(!(ops=rhi_compacted_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    rc=ops->limits(rhi->state,&limits);
    if(rc!=RHI_OK)return rc;
    if(!limits.max_candidates||limits.max_candidates>RHI_COMPACTED_DRAW_MAX_CANDIDATES||
       !limits.max_plans||limits.max_plans>RHI_HANDLE_SLOT_MASK+1u)return RHI_ERROR_UNSUPPORTED;
    *out=limits;return RHI_OK;
}
rhi_result_t rhi_prepare_compacted_draw(rhi_t *rhi,rhi_buffer_t indices,
    uint32_t index_count,uint32_t first_index,int32_t base_vertex,uint32_t capacity,rhi_pipeline_t *out)
{
    const rhi_compacted_draw_backend_t *ops;
    rhi_pipeline_t plan=0;
    rhi_result_t rc;
    if(out)*out=0;
    if(!rhi||!indices||!index_count||!capacity||!out)return RHI_ERROR_INVALID_ARGUMENT;
    if(capacity>RHI_COMPACTED_DRAW_MAX_CANDIDATES||
       (uint64_t)first_index+index_count>UINT32_MAX)return RHI_ERROR_LIMIT;
    if(rhi->recording!=RHI_STATE_IDLE)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_compacted_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    rc=ops->prepare(rhi->state,indices,index_count,first_index,base_vertex,capacity,&plan);
    if(rc!=RHI_OK)return rc;
    if(!plan)return RHI_ERROR_BACKEND;
    *out=plan;return RHI_OK;
}
rhi_result_t rhi_compact_indices(rhi_t *rhi,rhi_pipeline_t plan,rhi_buffer_t mask,
    rhi_buffer_t visible_ids,uint32_t count)
{
    const rhi_compacted_draw_backend_t *ops;
    if(!rhi||!plan||!mask||!visible_ids||mask==visible_ids)return RHI_ERROR_INVALID_ARGUMENT;
    if(count>RHI_COMPACTED_DRAW_MAX_CANDIDATES)return RHI_ERROR_LIMIT;
    if(rhi->recording!=RHI_STATE_FRAME)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_compacted_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    return ops->compact(rhi->state,plan,mask,visible_ids,count);
}
rhi_result_t rhi_draw_indexed_compacted(rhi_t *rhi,rhi_pipeline_t plan,uint32_t visible_push_offset)
{
    const rhi_compacted_draw_backend_t *ops;
    rhi_result_t rc;
    if(!rhi||!plan||(visible_push_offset&3u)||visible_push_offset>RHI_MAX_PUSH_CONSTANTS-4u)
        return RHI_ERROR_INVALID_ARGUMENT;
    if(rhi->recording!=RHI_STATE_PASS||!rhi->pipeline_bound)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_compacted_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    rc=ops->draw(rhi->state,plan,visible_push_offset);
    /* GPU-generated instance count is intentionally not read back for stats.
     * Triangle stats count only draws with a CPU-known instance count. */
    if(rc==RHI_OK)++rhi->stats.draws;
    else if(rc==RHI_ERROR_LIMIT)++rhi->stats.limit_hits;
    return rc;
}
rhi_result_t rhi_destroy_compacted_draw(rhi_t *rhi,rhi_pipeline_t plan)
{
    const rhi_compacted_draw_backend_t *ops;
    if(!rhi||!plan)return RHI_ERROR_INVALID_ARGUMENT;
    if(rhi->recording!=RHI_STATE_IDLE)return RHI_ERROR_INVALID_STATE;
    if(!(ops=rhi_compacted_ops(rhi)))return RHI_ERROR_UNSUPPORTED;
    return ops->destroy(rhi->state,plan);
}
