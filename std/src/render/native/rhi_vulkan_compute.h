/* A prepared map has fixed bindings and mapped storage. It never borrows the
 * frame's descriptor pool or ring. Dispatch is synchronous and between frames. */
static rv_kernel_t *rv_find_kernel(rv_t *v, uint32_t handle)
{
    uint32_t i = (handle & RHI_HANDLE_SLOT_MASK) - RV_PIPELINE_CAPACITY;
    rv_kernel_t *slot;
    if (i >= RV_KERNEL_CAPACITY || rv_handle_kind(handle) != RV_KIND_PIPELINE) return NULL;
    slot = &v->kernels[i];
    return slot->pipeline && slot->generation == rv_handle_generation(handle) ? slot : NULL;
}

static void rv_drop_kernel(rv_t *v, rv_kernel_t *k)
{
    if (k->pipeline) vkDestroyPipeline(v->device, k->pipeline, NULL);
    if (k->layout) vkDestroyPipelineLayout(v->device, k->layout, NULL);
    if (k->pool) vkDestroyDescriptorPool(v->device, k->pool, NULL);
    if (k->bindings) vkDestroyDescriptorSetLayout(v->device, k->bindings, NULL);
    rv_free_mapped_buffer(v, &k->output);
    rv_free_mapped_buffer(v, &k->input);
    *k = (rv_kernel_t){.generation = k->generation};
}

static rhi_result_t rv_compute_destroy(void *state, uint32_t handle)
{
    rv_t *v = state;
    rv_kernel_t *k = rv_find_kernel(v, handle);
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if (!k) return RHI_ERROR_INVALID_HANDLE;
    rv_drop_kernel(v, k);
    return RHI_OK;
}

static rhi_result_t rv_compute_create(void *state, const uint32_t *words, size_t bytes,
                                      uint32_t width, uint32_t capacity, uint32_t *out)
{
    rv_t *v = state;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    rv_kernel_t *k;
    uint32_t index, i;
    const VkDeviceSize size = (VkDeviceSize)capacity * 4;
    const rhi_shader_desc_t shader = {
        .bindless_spirv = words, .bindless_size = bytes, .fallback_spirv = words, .fallback_size = bytes };
    VkShaderModule module = VK_NULL_HANDLE;
    const VkDescriptorSetLayoutBinding bindings[] = {
        {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL}
    };
    const VkDescriptorSetLayoutCreateInfo set = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 2, .pBindings = bindings };
    const VkDescriptorPoolSize pool_size = {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2};
    const VkDescriptorPoolCreateInfo pool = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1,
        .poolSizeCount = 1, .pPoolSizes = &pool_size };
    const VkPushConstantRange range = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 4};
    VkDescriptorSetAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorSetCount = 1 };
    VkPipelineLayoutCreateInfo layout = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1,
        .pushConstantRangeCount = 1, .pPushConstantRanges = &range };
    VkComputePipelineCreateInfo create = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                   .stage = VK_SHADER_STAGE_COMPUTE_BIT, .pName = "main" } };
    VkDescriptorBufferInfo buffers[2];
    VkWriteDescriptorSet writes[2];
    rhi_result_t status;
    if (!(v->queue_info.queueFlags & VK_QUEUE_COMPUTE_BIT) ||
        width > v->limits.maxComputeWorkGroupSize[0] || width > v->limits.maxComputeWorkGroupInvocations ||
        size > v->limits.maxStorageBufferRange ||
        1u + (capacity - 1u) / width > v->limits.maxComputeWorkGroupCount[0]) return RHI_ERROR_UNSUPPORTED;
    for (index = 0; index < RV_KERNEL_CAPACITY; ++index) {
        k = &v->kernels[index];
        if (!k->pipeline && k->generation < RV_MAX_GENERATION) break;
    }
    if (index == RV_KERNEL_CAPACITY) return RHI_ERROR_LIMIT;
    k = &v->kernels[index];
    status = rv_make_shader(v, &shader, &module);
    if (status != RHI_OK) return status;
    status = rv_make_mapped_buffer(v, size, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &k->input);
    if (status != RHI_OK) goto done;
    status = rv_make_mapped_buffer(v, size, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &k->output);
    if (status != RHI_OK) goto done;
    status = rv_vk_result(v, vkCreateDescriptorSetLayout(v->device, &set, NULL, &k->bindings), "map layout");
    if (status != RHI_OK) goto done;
    status = rv_vk_result(v, vkCreateDescriptorPool(v->device, &pool, NULL, &k->pool), "map pool");
    if (status != RHI_OK) goto done;
    alloc.descriptorPool = k->pool;
    alloc.pSetLayouts = &k->bindings;
    status = rv_vk_result(v, vkAllocateDescriptorSets(v->device, &alloc, &k->set), "map descriptors");
    if (status != RHI_OK) goto done;
    for (i = 0; i < 2; ++i) {
        buffers[i] = (VkDescriptorBufferInfo){i ? k->output.buffer : k->input.buffer, 0, size};
        writes[i] = (VkWriteDescriptorSet){
            .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = k->set, .dstBinding = i,
            .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &buffers[i] };
    }
    vkUpdateDescriptorSets(v->device, 2, writes, 0, NULL);
    layout.pSetLayouts = &k->bindings;
    status = rv_vk_result(v, vkCreatePipelineLayout(v->device, &layout, NULL, &k->layout), "map pipeline layout");
    if (status != RHI_OK) goto done;
    create.layout = k->layout;
    create.stage.module = module;
    status = rv_vk_result(v, vkCreateComputePipelines(v->device, v->pipeline_cache, 1, &create, NULL,
                                                      &k->pipeline), "map pipeline");
    if (status == RHI_OK) {
        k->width = width;
        k->capacity = capacity;
        *out = rv_make_handle(++k->generation, RV_KIND_PIPELINE, RV_PIPELINE_CAPACITY + index);
    }
done:
    vkDestroyShaderModule(v->device, module, NULL);
    if (status != RHI_OK) rv_drop_kernel(v, k);
    return status;
}

static rhi_result_t rv_compute_run(void *state, uint32_t handle, const uint32_t *in, uint32_t *out,
                                   uint32_t count)
{
    rv_t *v = state;
    rv_kernel_t *k = rv_find_kernel(v, handle);
    rv_resources_t *r = &v->resources;
    VkCommandBuffer cmd = r->transfer_cmd;
    const VkCommandBufferBeginInfo begin = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT };
    const VkMemoryBarrier2 barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER_2,
        .srcStageMask = VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, .srcAccessMask = VK_ACCESS_2_SHADER_WRITE_BIT,
        .dstStageMask = VK_PIPELINE_STAGE_2_HOST_BIT, .dstAccessMask = VK_ACCESS_2_HOST_READ_BIT };
    const VkDependencyInfo dependency = { .sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
        .memoryBarrierCount = 1, .pMemoryBarriers = &barrier };
    const VkCommandBufferSubmitInfo command = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO, .commandBuffer = cmd };
    const VkSubmitInfo2 submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2, .commandBufferInfoCount = 1, .pCommandBufferInfos = &command };
    VkResult result;
    rhi_result_t status;
    if (!k) return RHI_ERROR_INVALID_HANDLE;
    if (r->transfer_pending || v->failed) return RHI_ERROR_INVALID_STATE;
    if (count > k->capacity) return RHI_ERROR_LIMIT;
    if (!count) return RHI_OK;
    memcpy(k->input.data, in, (size_t)count * 4u);
    status = rv_flush_buffer(v, &k->input, 0, VK_WHOLE_SIZE);
    if (status != RHI_OK) return status;
    result = vkResetCommandPool(v->device, r->transfer_pool, 0);
    if (result == VK_SUCCESS) result = vkBeginCommandBuffer(cmd, &begin);
    if (result != VK_SUCCESS) return rv_vk_result(v, result, "begin compute");
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, k->pipeline);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, k->layout, 0, 1, &k->set, 0, NULL);
    vkCmdPushConstants(cmd, k->layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 4, &count);
    vkCmdDispatch(cmd, (count - 1u) / k->width + 1u, 1, 1);
    vkCmdPipelineBarrier2(cmd, &dependency);
    result = vkEndCommandBuffer(cmd);
    if (result == VK_SUCCESS) result = vkResetFences(v->device, 1, &r->transfer_fence);
    if (result == VK_SUCCESS) result = vkQueueSubmit2(v->graphics_queue, 1, &submit, r->transfer_fence);
    if (result != VK_SUCCESS) return rv_vk_result(v, result, "submit compute");
    do {
        result = vkWaitForFences(v->device, 1, &r->transfer_fence, VK_TRUE, UINT64_MAX);
    } while (result == VK_TIMEOUT);
    if (result != VK_SUCCESS) {
        r->transfer_pending = VK_TRUE;
        v->failed = 1;
        return rv_vk_result(v, result, "wait compute");
    }
    if (!k->output.coherent) {
        const VkMappedMemoryRange invalidate = {
            .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE, .memory = k->output.memory, .size = VK_WHOLE_SIZE };
        result = vkInvalidateMappedMemoryRanges(v->device, 1, &invalidate);
        if (result != VK_SUCCESS) return rv_vk_result(v, result, "read compute");
    }
    memcpy(out, k->output.data, (size_t)count * 4u);
    return RHI_OK;
}
