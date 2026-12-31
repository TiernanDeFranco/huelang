/* This provider admits a Vulkan 1.3 instance and physical device, so driver
 * properties are core (1.2). Query only the selected actual physical device. */
static rhi_result_t rv_cache_identity(const void *state, rhi_cache_identity_t *out)
{
    const rv_t *v = state;
    if (v->failed) return RHI_ERROR_BACKEND;
    VkPhysicalDeviceDriverProperties driver = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES };
    VkPhysicalDeviceProperties2 props = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver };
    rhi_cache_identity_t value = {0};
    vkGetPhysicalDeviceProperties2(v->physical, &props);
    if (props.properties.apiVersion < VK_API_VERSION_1_3) return RHI_ERROR_UNSUPPORTED;
    value.schema = RHI_CACHE_IDENTITY_SCHEMA;
    value.backend = RHI_CACHE_IDENTITY_VULKAN;
    value.vendor_id = props.properties.vendorID;
    value.device_id = props.properties.deviceID;
    value.api_version = props.properties.apiVersion;
    value.driver_version = props.properties.driverVersion;
    value.driver_implementation = (uint32_t)driver.driverID;
    value.driver_conformance = ((uint32_t)driver.conformanceVersion.major << 24) |
        ((uint32_t)driver.conformanceVersion.minor << 16) |
        ((uint32_t)driver.conformanceVersion.subminor << 8) | driver.conformanceVersion.patch;
    value.bindless = v->bindless;
    value.feature_flags = ((v->queue_info.queueFlags & VK_QUEUE_COMPUTE_BIT) ? RHI_CACHE_FEATURE_COMPUTE : 0) |
        (v->mesh_enabled ? RHI_CACHE_FEATURE_MESH : 0) | (v->bc_compression ? RHI_CACHE_FEATURE_BC : 0);
    memcpy(value.pipeline_cache_uuid, props.properties.pipelineCacheUUID, sizeof value.pipeline_cache_uuid);
    *out = value;
    return RHI_OK;
}

/* Queried on demand. Budget values are the driver's current device-local
 * estimates. Zero means no budget extension, not an allocation guarantee. */
static void rv_capabilities(const void *state, rhi_capabilities_t *out)
{
    const rv_t *v = state;
    VkPhysicalDeviceMemoryBudgetPropertiesEXT budget = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT };
    VkPhysicalDeviceMemoryProperties2 memory = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2,
        .pNext = v->budget_enabled ? &budget : NULL };
    VkFormatProperties format;
    uint32_t i;
    vkGetPhysicalDeviceMemoryProperties2(v->physical, &memory);
    for (i = 0; i < memory.memoryProperties.memoryHeapCount; ++i) {
        const VkMemoryHeap *heap = &memory.memoryProperties.memoryHeaps[i];
        if (heap->flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) {
            out->local_heap_bytes += heap->size;
            out->local_budget_bytes += budget.heapBudget[i];
            out->local_usage_bytes += budget.heapUsage[i];
        }
    }
    vkGetPhysicalDeviceFormatProperties(v->physical, VK_FORMAT_R8G8B8A8_SRGB, &format);
    out->rgba8_srgb = (format.optimalTilingFeatures &
        (VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT)) ==
        (VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT);
    out->bc_compression = v->bc_compression;
    out->compute = (v->queue_info.queueFlags & VK_QUEUE_COMPUTE_BIT) != 0;
    out->mesh_shaders = v->mesh_enabled;
    out->timestamps = v->frames[0].timestamps != VK_NULL_HANDLE;
    out->max_texture_size = v->limits.maxImageDimension2D;
    out->max_workgroup_size = v->limits.maxComputeWorkGroupInvocations < v->limits.maxComputeWorkGroupSize[0]
        ? v->limits.maxComputeWorkGroupInvocations : v->limits.maxComputeWorkGroupSize[0];
    out->max_workgroups = v->limits.maxComputeWorkGroupCount[0];
    out->max_mesh_groups = v->max_mesh_groups;
    out->max_buffers = RV_PERSISTENT_BUFFER_CAPACITY;
    out->max_textures = RV_TEXTURE_CAPACITY;
    out->max_samplers = RV_SAMPLER_CAPACITY;
    out->max_pipelines = RV_PIPELINE_CAPACITY;
    out->upload_capacity = RV_UPLOAD_BYTES;
    out->max_frame_uploads = RV_FRAME_BUFFER_CAPACITY;
    out->max_fallback_draws = RV_FALLBACK_DRAWS;
}

static void rv_stats(const void *state, rhi_stats_t *stats)
{
    const rv_t *v = state;
    const rv_frame_resources_t *frame = &v->frames[v->last_frame].resources;
    const VkDeviceSize cursor = rv_align_up(frame->upload_cursor, v->resources.upload_alignment);
    uint32_t i;
    stats->gpu_ns = v->gpu_ns;
    stats->upload_available = cursor < RV_UPLOAD_BYTES && frame->upload_slots_used < RV_FRAME_BUFFER_CAPACITY ?
        (uint32_t)(RV_UPLOAD_BYTES - cursor) : 0;
    stats->descriptor_sets = frame->descriptor_sets_used;
    for (i = 0; i < RV_PERSISTENT_BUFFER_CAPACITY; ++i)
        if (v->resources.buffers[i].buffer && !v->resources.buffers[i].retire_mask) ++stats->buffers;
    for (i = 0; i < RV_TEXTURE_CAPACITY; ++i)
        if (v->resources.textures[i].image && !v->resources.textures[i].retire_mask) ++stats->textures;
    for (i = 0; i < RV_SAMPLER_CAPACITY; ++i)
        if (v->resources.samplers[i].sampler && !v->resources.samplers[i].retire_mask) ++stats->samplers;
    for (i = 0; i < RV_PIPELINE_CAPACITY; ++i)
        if (v->resources.pipelines[i].pipeline && !v->resources.pipelines[i].retire_mask) ++stats->pipelines;
}

static rhi_result_t rv_name(void *state, uint32_t type, uint32_t handle, const char *name)
{
    rv_t *v = state;
    VkDebugUtilsObjectNameInfoEXT info = {
        .sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_OBJECT_NAME_INFO_EXT,
        .pObjectName = name };
    if (!v->set_name) return RHI_ERROR_UNSUPPORTED;
    switch (type) {
    case RHI_RESOURCE_BUFFER: {
        const rv_buffer_t *b = rv_find_buffer(v, handle);
        if (!b) return RHI_ERROR_INVALID_HANDLE;
        info.objectType = VK_OBJECT_TYPE_BUFFER;
        info.objectHandle = (uint64_t)b->buffer;
        break;
    }
    case RHI_RESOURCE_TEXTURE: {
        const rv_texture_t *t = rv_find_texture(v, handle);
        if (!t) return RHI_ERROR_INVALID_HANDLE;
        info.objectType = VK_OBJECT_TYPE_IMAGE;
        info.objectHandle = (uint64_t)t->image;
        break;
    }
    case RHI_RESOURCE_SAMPLER: {
        const rv_sampler_t *s = rv_find_sampler(v, handle);
        if (!s) return RHI_ERROR_INVALID_HANDLE;
        info.objectType = VK_OBJECT_TYPE_SAMPLER;
        info.objectHandle = (uint64_t)s->sampler;
        break;
    }
    case RHI_RESOURCE_PIPELINE: {
        const rv_pipeline_t *p = rv_find_pipeline(v, handle);
        if (!p) return RHI_ERROR_INVALID_HANDLE;
        info.objectType = VK_OBJECT_TYPE_PIPELINE;
        info.objectHandle = (uint64_t)p->pipeline;
        break;
    }
    default: return RHI_ERROR_INVALID_ARGUMENT;
    }
    return rv_vk_result(v, v->set_name(v->device, &info), "vkSetDebugUtilsObjectNameEXT");
}

static rhi_result_t rv_marker(void *state, const char *name)
{
    rv_t *v = state;
    const VkDebugUtilsLabelEXT label = {
        .sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_LABEL_EXT, .pLabelName = name };
    if (!v->marker) return RHI_ERROR_UNSUPPORTED;
    v->marker(v->frames[v->frame_index].cmd, &label);
    return RHI_OK;
}

static rhi_result_t rv_start_profiling(rv_t *v)
{
    const VkPipelineCacheCreateInfo cache = { .sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO };
    VkQueryPoolCreateInfo queries = {
        .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 2 };
    VkResult result = vkCreatePipelineCache(v->device, &cache, NULL, &v->pipeline_cache);
    uint32_t i;
    if (result != VK_SUCCESS) return rv_vk_result(v, result, "vkCreatePipelineCache");
    v->profile_passes = getenv("HUE_RHI_PROFILE_PASSES") != NULL;
    if (v->profile_passes) queries.queryCount = RV_PROFILE_QUERIES;
    if (v->queue_info.timestampValidBits) {
        for (i = 0; i < RV_FRAME_COUNT; ++i) {
            result = vkCreateQueryPool(v->device, &queries, NULL, &v->frames[i].timestamps);
            if (result != VK_SUCCESS) return rv_vk_result(v, result, "vkCreateQueryPool");
        }
    }
    return RHI_OK;
}

static void rv_start_timing(rv_t *v, rv_frame_t *frame)
{
    v->last_frame = v->frame_index;
    if (!frame->timestamps) return;
    /* The frame fence is signaled before this slot is reused. No extra GPU wait. */
    if (frame->submitted) {
        uint64_t ticks[2];
        if (vkGetQueryPoolResults(v->device, frame->timestamps, 0, 2, sizeof ticks, ticks,
                                  sizeof ticks[0], VK_QUERY_RESULT_64_BIT) == VK_SUCCESS) {
            const uint64_t mask = UINT64_MAX >> (64u - v->queue_info.timestampValidBits);
            const double ns = (double)((ticks[1] - ticks[0]) & mask) * (double)v->limits.timestampPeriod;
            v->gpu_ns = ns < (double)UINT64_MAX ? (uint64_t)ns : UINT64_MAX;
        }
    }
    if (v->profile_passes && frame->submitted && frame->profile_count && !frame->profile_overflow) {
        uint64_t marks[2 * RV_PROFILE_PASSES];
        uint32_t count = 2 * frame->profile_count;
        if (vkGetQueryPoolResults(v->device, frame->timestamps, 2, count, count * sizeof marks[0], marks,
                                 sizeof marks[0], VK_QUERY_RESULT_64_BIT) == VK_SUCCESS) {
            const uint64_t mask = UINT64_MAX >> (64u - v->queue_info.timestampValidBits);
            for (uint32_t j=0; j<frame->profile_count; ++j) {
                char msg[160];
                const double ns = (double)((marks[2*j+1] - marks[2*j]) & mask) * (double)v->limits.timestampPeriod;
                snprintf(msg,sizeof msg,"GPU_PASS index=%u target=%u ns=%.0f",j,frame->profile_kind[j],ns);
                rv_log(v,msg);
            }
        }
    }
    frame->profile_count=0;
    frame->profile_overflow=0;
    vkCmdResetQueryPool(frame->cmd, frame->timestamps, 0, v->profile_passes ? RV_PROFILE_QUERIES : 2);
    vkCmdWriteTimestamp2(frame->cmd, VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT, frame->timestamps, 0);
}
 
static void rv_profile_pass_begin(rv_t *v, uint32_t kind)
{
    if (!v->profile_passes) return;
    rv_frame_t *f=&v->frames[v->frame_index];
    if (!f->timestamps) return;
    if (f->profile_count >= RV_PROFILE_PASSES) { f->profile_overflow=1; return; }
    f->profile_kind[f->profile_count]=kind;
    vkCmdWriteTimestamp2(f->cmd,VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,f->timestamps,2+2*f->profile_count);
}
static void rv_profile_pass_end(rv_t *v)
{
    if (!v->profile_passes) return;
    rv_frame_t *f=&v->frames[v->frame_index];
    if (!f->timestamps || f->profile_overflow || f->profile_count>=RV_PROFILE_PASSES) return;
    vkCmdWriteTimestamp2(f->cmd,VK_PIPELINE_STAGE_2_BOTTOM_OF_PIPE_BIT,f->timestamps,3+2*f->profile_count);
    ++f->profile_count;
}
