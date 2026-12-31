#include "rhi_vulkan_resident_reflect.h"
static uint32_t rv_resident_issue(_Atomic uint32_t *counter){
    uint32_t old=atomic_load_explicit(counter,memory_order_relaxed);
    while(old<RV_RESIDENT_GENERATIONS){if(atomic_compare_exchange_weak_explicit(counter,&old,old+1,memory_order_relaxed,memory_order_relaxed))return RV_RESIDENT_GENERATION_BASE+old;}
    return 0;
}
static rhi_result_t rv_resident_limits(const void *state,rhi_resident_limits_t *out){
    const rv_t *v=state;if(!out)return RHI_ERROR_INVALID_ARGUMENT;memset(out,0,sizeof *out);if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(!(v->queue_info.queueFlags&VK_QUEUE_COMPUTE_BIT))return RHI_ERROR_UNSUPPORTED;
#define MIN(a,b) ((a)<(b)?(a):(b))
    out->max_bindings=MIN(RHI_RESIDENT_MAX_BINDINGS,MIN(v->limits.maxPerStageResources,MIN(v->limits.maxPerStageDescriptorStorageBuffers,v->limits.maxDescriptorSetStorageBuffers)));
    out->max_storage_bytes=MIN(RHI_RESIDENT_MAX_STORAGE_BYTES,v->limits.maxStorageBufferRange);
    out->max_workgroup_size=MIN(RHI_RESIDENT_MAX_WORKGROUP_SIZE,MIN(v->limits.maxComputeWorkGroupSize[0],v->limits.maxComputeWorkGroupInvocations));
    out->max_workgroups=MIN(RHI_RESIDENT_MAX_GROUPS,v->limits.maxComputeWorkGroupCount[0]);
    out->max_pipelines=RV_RESIDENT_PIPELINES;out->max_dispatches_per_frame=RV_RESIDENT_DISPATCHES;return RHI_OK;
#undef MIN
}
static rhi_result_t rv_resident_create_storage(void *state,const rhi_storage_desc_t *d,rhi_buffer_t *out){
    rv_t *v=state;rv_resources_t *r=&v->resources;rv_buffer_t allocation={0};rv_mapped_buffer_t stage={0};rhi_resident_limits_t limits;
    uint32_t index,generation=0,pending;VkResult e;rhi_result_t status;if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out=0;
    if(v->frame_recording)return RHI_ERROR_INVALID_STATE;
    if((status=rv_resident_limits(v,&limits))!=RHI_OK)return status;
    if(!d||!d->size||(d->size&3u)||(d->access!=RHI_STORAGE_READ&&d->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE)))return RHI_ERROR_INVALID_ARGUMENT;
    if(d->size>limits.max_storage_bytes)return RHI_ERROR_LIMIT;
    if((status=rv_poll_resource_frames(v,&pending))!=RHI_OK)return status;
    for(index=0;index<RV_PERSISTENT_BUFFER_CAPACITY;++index)if(!r->buffers[index].buffer&&(generation=rv_resident_issue(&rv_resident_buffer_ids[index])))break;
    if(index==RV_PERSISTENT_BUFFER_CAPACITY)return RHI_ERROR_LIMIT;
    VkBufferCreateInfo create={.sType=VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,.size=d->size,.usage=VK_BUFFER_USAGE_STORAGE_BUFFER_BIT|VK_BUFFER_USAGE_INDEX_BUFFER_BIT|VK_BUFFER_USAGE_TRANSFER_DST_BIT,.sharingMode=VK_SHARING_MODE_EXCLUSIVE};
    status=rv_vk_result(v,vkCreateBuffer(v->device,&create,NULL,&allocation.buffer),"resident storage buffer");if(status!=RHI_OK)goto fail;
    VkMemoryRequirements req;vkGetBufferMemoryRequirements(v->device,allocation.buffer,&req);
    status=rv_allocate_memory(v,&req,allocation.buffer,VK_NULL_HANDLE,VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,&allocation.memory,NULL);if(status!=RHI_OK)goto fail;
    status=rv_vk_result(v,vkBindBufferMemory(v->device,allocation.buffer,allocation.memory,0),"resident storage memory");if(status!=RHI_OK)goto fail;
    if(d->data){status=rv_make_mapped_buffer(v,d->size,VK_BUFFER_USAGE_TRANSFER_SRC_BIT,&stage);if(status!=RHI_OK)goto fail;memcpy(stage.data,d->data,d->size);status=rv_flush_buffer(v,&stage,0,VK_WHOLE_SIZE);if(status!=RHI_OK)goto fail;}
    VkCommandBuffer cmd=r->transfer_cmd;VkCommandBufferBeginInfo begin={.sType=VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,.flags=VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    e=vkResetCommandPool(v->device,r->transfer_pool,0);if(e==VK_SUCCESS)e=vkBeginCommandBuffer(cmd,&begin);if(e!=VK_SUCCESS){status=rv_vk_result(v,e,"resident transfer begin");goto fail;}
    if(d->data){VkBufferCopy copy={.size=d->size};vkCmdCopyBuffer(cmd,stage.buffer,allocation.buffer,1,&copy);}else vkCmdFillBuffer(cmd,allocation.buffer,0,d->size,0);
    VkBufferMemoryBarrier2 barrier={.sType=VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2,.srcStageMask=VK_PIPELINE_STAGE_2_TRANSFER_BIT,.srcAccessMask=VK_ACCESS_2_TRANSFER_WRITE_BIT,.dstStageMask=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,.dstAccessMask=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT,.srcQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,.dstQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,.buffer=allocation.buffer,.size=d->size};
    VkDependencyInfo dep={.sType=VK_STRUCTURE_TYPE_DEPENDENCY_INFO,.bufferMemoryBarrierCount=1,.pBufferMemoryBarriers=&barrier};vkCmdPipelineBarrier2(cmd,&dep);
    e=vkEndCommandBuffer(cmd);if(e==VK_SUCCESS)e=vkResetFences(v->device,1,&r->transfer_fence);if(e!=VK_SUCCESS){status=rv_vk_result(v,e,"resident transfer end");goto fail;}
    VkCommandBufferSubmitInfo command={.sType=VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO,.commandBuffer=cmd};VkSubmitInfo2 submit={.sType=VK_STRUCTURE_TYPE_SUBMIT_INFO_2,.commandBufferInfoCount=1,.pCommandBufferInfos=&command};
    e=vkQueueSubmit2(v->graphics_queue,1,&submit,r->transfer_fence);if(e!=VK_SUCCESS){status=rv_vk_result(v,e,"resident transfer submit");goto fail;}
    e=vkWaitForFences(v->device,1,&r->transfer_fence,VK_TRUE,UINT64_MAX);if(e!=VK_SUCCESS){r->transfer_pending=VK_TRUE;v->failed=1;r->transfer_staging=stage;r->transfer_buffer=allocation;return rv_vk_result(v,e,"resident transfer completion");}
    rv_free_mapped_buffer(v,&stage);allocation.size=d->size;allocation.access=d->access;allocation.ordinary_generation=r->buffers[index].generation;allocation.generation=generation;r->buffers[index]=allocation;
    VkDescriptorBufferInfo info={allocation.buffer,0,allocation.size};rv_write_heap(v,RHI_RESOURCE_BUFFER,index,&info,NULL);*out=rv_make_handle(generation,RHI_RESOURCE_BUFFER,index);return RHI_OK;
fail:rv_free_mapped_buffer(v,&stage);rv_drop_buffer(v,&allocation);return status;
}
static rv_resident_t *rv_find_resident(rv_t *v,rhi_pipeline_t h){uint32_t i=(h&RHI_HANDLE_SLOT_MASK)-RV_PIPELINE_CAPACITY-RV_KERNEL_CAPACITY;if(rv_handle_kind(h)!=RV_KIND_PIPELINE||i>=RV_RESIDENT_PIPELINES)return NULL;rv_resident_t *k=&v->resident[i];return k->pipeline&&!k->retire_mask&&k->generation==rv_handle_generation(h)?k:NULL;}
static rhi_result_t rv_resident_create_pipeline(void *state,const uint32_t *words,size_t bytes,rhi_pipeline_t *out){
    rv_t *v=state;rhi_resident_packet_t p;rhi_resident_limits_t limit;rhi_result_t status;uint32_t index,generation=0,pending;VkShaderModule module=VK_NULL_HANDLE;if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out=0;
    if(v->frame_recording)return RHI_ERROR_INVALID_STATE;if((status=rv_resident_limits(v,&limit))!=RHI_OK)return status;
    if((status=rhi_resident_parse_packet(words,bytes,&p))!=RHI_OK)return status;
    if(p.backend!=RHI_RESIDENT_BACKEND_VULKAN)return RHI_ERROR_UNSUPPORTED;
    if(p.binding_count>limit.max_bindings||p.workgroup_size>limit.max_workgroup_size||p.group_count>limit.max_workgroups)return RHI_ERROR_LIMIT;
    for(uint32_t i=0;i<p.binding_count;++i)if(p.bindings[i].min_bytes>limit.max_storage_bytes)return RHI_ERROR_LIMIT;
    if(!rv_resident_reflect(&p))return RHI_ERROR_INVALID_ARGUMENT;
    if((status=rv_poll_resource_frames(v,&pending))!=RHI_OK)return status;
    for(index=0;index<RV_RESIDENT_PIPELINES;++index)if(!v->resident[index].pipeline&&(generation=rv_resident_issue(&rv_resident_pipeline_ids[index])))break;
    if(index==RV_RESIDENT_PIPELINES)return RHI_ERROR_LIMIT;rv_resident_t *k=&v->resident[index];
    VkDescriptorSetLayoutBinding bindings[RHI_RESIDENT_MAX_BINDINGS]={0};for(uint32_t i=0;i<p.binding_count;++i)bindings[i]=(VkDescriptorSetLayoutBinding){i,VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,1,VK_SHADER_STAGE_COMPUTE_BIT,NULL};
    VkDescriptorSetLayoutCreateInfo set={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,.bindingCount=p.binding_count,.pBindings=bindings};
    VkDescriptorPoolSize ps={VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,p.binding_count*RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES};VkDescriptorPoolCreateInfo pool={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,.maxSets=RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES,.poolSizeCount=1,.pPoolSizes=&ps};
    VkPipelineLayoutCreateInfo layout={.sType=VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,.setLayoutCount=1,.pSetLayouts=&k->bindings};VkDescriptorSetLayout layouts[RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES];
    VkDescriptorSetAllocateInfo sets={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,.descriptorSetCount=RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES,.pSetLayouts=layouts};
    const rhi_shader_desc_t shader={.bindless_spirv=p.code,.bindless_size=p.code_bytes,.fallback_spirv=p.code,.fallback_size=p.code_bytes};
    status=rv_make_shader(v,&shader,&module);if(status!=RHI_OK)goto fail;
    status=rv_vk_result(v,vkCreateDescriptorSetLayout(v->device,&set,NULL,&k->bindings),"resident binding layout");if(status!=RHI_OK)goto fail;
    status=rv_vk_result(v,vkCreateDescriptorPool(v->device,&pool,NULL,&k->pool),"resident descriptor pool");if(status!=RHI_OK)goto fail;
    for(uint32_t i=0;i<RV_FRAME_COUNT*RV_RESIDENT_DISPATCHES;++i)layouts[i]=k->bindings;sets.descriptorPool=k->pool;
    status=rv_vk_result(v,vkAllocateDescriptorSets(v->device,&sets,k->sets),"resident frame sets");if(status!=RHI_OK)goto fail;
    status=rv_vk_result(v,vkCreatePipelineLayout(v->device,&layout,NULL,&k->layout),"resident pipeline layout");if(status!=RHI_OK)goto fail;
    VkComputePipelineCreateInfo create={.sType=VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,.layout=k->layout,.stage={.sType=VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,.stage=VK_SHADER_STAGE_COMPUTE_BIT,.module=module,.pName="main"}};
    status=rv_vk_result(v,vkCreateComputePipelines(v->device,v->pipeline_cache,1,&create,NULL,&k->pipeline),"resident pipeline");if(status!=RHI_OK)goto fail;
    k->generation=generation;k->binding_count=p.binding_count;k->groups=p.group_count;memcpy(k->binding,p.bindings,p.binding_count*sizeof p.bindings[0]);*out=rv_make_handle(generation,RV_KIND_PIPELINE,RV_PIPELINE_CAPACITY+RV_KERNEL_CAPACITY+index);
fail:if(module)vkDestroyShaderModule(v->device,module,NULL);if(status!=RHI_OK)rv_drop_resident(v,k);return status;
}
static rhi_result_t rv_resident_dispatch(void *state,rhi_pipeline_t handle,const rhi_buffer_t *handles,uint32_t count,uint32_t groups){
    rv_t *v=state;if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;if(!v->frame_recording||v->target_active||v->swap_pass_active)return RHI_ERROR_INVALID_STATE;
    rv_resident_t *k=rv_find_resident(v,handle);if(!k)return RHI_ERROR_INVALID_HANDLE;
    if(!handles||count!=k->binding_count||groups!=k->groups)return RHI_ERROR_INVALID_ARGUMENT;
    if(v->resident_cursor>=RV_RESIDENT_DISPATCHES)return RHI_ERROR_LIMIT;
    VkDescriptorBufferInfo infos[RHI_RESIDENT_MAX_BINDINGS];VkWriteDescriptorSet writes[RHI_RESIDENT_MAX_BINDINGS];VkBufferMemoryBarrier2 before[RHI_RESIDENT_MAX_BINDINGS],after[RHI_RESIDENT_MAX_BINDINGS];uint32_t across=0,ac=0;
    VkDescriptorSet set=k->sets[v->frame_index*RV_RESIDENT_DISPATCHES+v->resident_cursor];
    for(uint32_t i=0;i<count;++i){rv_buffer_t *slot=rv_find_buffer(v,handles[i]);const rhi_resident_binding_t *b=&k->binding[i];if(!slot||!slot->access||slot->generation<RV_RESIDENT_GENERATION_BASE||slot->generation>=RV_RESIDENT_GENERATION_BASE+RV_RESIDENT_GENERATIONS)return RHI_ERROR_INVALID_HANDLE;
        if(slot->size<b->min_bytes||(slot->access&b->access)!=b->access||(v->limits.minStorageBufferOffsetAlignment&&slot->offset%v->limits.minStorageBufferOffsetAlignment))return RHI_ERROR_INVALID_ARGUMENT;
        int duplicate=0;for(uint32_t j=0;j<i;++j)if(handles[i]==handles[j]){if((b->access|k->binding[j].access)&RHI_STORAGE_WRITE)return RHI_ERROR_INVALID_ARGUMENT;duplicate=1;}
        infos[i]=(VkDescriptorBufferInfo){slot->buffer,slot->offset,b->min_bytes};writes[i]=(VkWriteDescriptorSet){.sType=VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,.dstSet=set,.dstBinding=i,.descriptorCount=1,.descriptorType=VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,.pBufferInfo=&infos[i]};
        if(duplicate)continue;before[ac++]=(VkBufferMemoryBarrier2){.sType=VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2,.srcStageMask=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,.srcAccessMask=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT,.dstStageMask=VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,.dstAccessMask=VK_ACCESS_2_SHADER_STORAGE_READ_BIT|((b->access&RHI_STORAGE_WRITE)?VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT:0),.srcQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,.dstQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,.buffer=slot->buffer,.offset=slot->offset,.size=slot->size};
        if(b->access&RHI_STORAGE_WRITE){after[across]=before[ac-1];after[across].srcStageMask=VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT;after[across].srcAccessMask=VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT;after[across].dstStageMask=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;after[across++].dstAccessMask=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT;}
    }
    ++v->resident_cursor;vkUpdateDescriptorSets(v->device,count,writes,0,NULL);VkCommandBuffer cmd=v->frames[v->frame_index].cmd;VkDependencyInfo dep={.sType=VK_STRUCTURE_TYPE_DEPENDENCY_INFO,.bufferMemoryBarrierCount=ac,.pBufferMemoryBarriers=before};vkCmdPipelineBarrier2(cmd,&dep);
    vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_COMPUTE,k->pipeline);vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_COMPUTE,k->layout,0,1,&set,0,NULL);vkCmdDispatch(cmd,groups,1,1);dep.bufferMemoryBarrierCount=across;dep.pBufferMemoryBarriers=after;vkCmdPipelineBarrier2(cmd,&dep);
    /* A successful ordinary resident writer invalidates compacted-ID
     * provenance, even when the shader stores the same values. */
    for(uint32_t i=0;i<count;++i)if(k->binding[i].access&RHI_STORAGE_WRITE){
        rv_buffer_t *slot=rv_find_buffer(v,handles[i]);slot->compact_owner=0;slot->compact_epoch=0;
    }
    return RHI_OK;
}
static rhi_result_t rv_resident_destroy_pipeline(void *state,rhi_pipeline_t handle){rv_t *v=state;if(v->frame_recording)return RHI_ERROR_INVALID_STATE;rv_resident_t *k=rv_find_resident(v,handle);if(!k)return RHI_ERROR_INVALID_HANDLE;uint32_t pending;rhi_result_t status=rv_poll_resource_frames(v,&pending);if(status!=RHI_OK)return status;if(pending){k->retire_mask=pending;++v->retired_resident;}else rv_drop_resident(v,k);return RHI_OK;}
static const rhi_resident_compute_backend_t rv_resident_backend={RHI_RESIDENT_COMPUTE_TABLE_VERSION,rv_resident_limits,rv_resident_create_storage,rv_resident_create_pipeline,rv_resident_dispatch,rv_resident_destroy_pipeline};
