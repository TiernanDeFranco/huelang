/* Trusted provider-owned sealed count/scan/scatter. No user-supplied shader
 * or writable indirect command descriptor is accepted by the public API. */
#include "rhi_vulkan_compaction_code.h"

typedef struct rv_compact_params {
    uint32_t count,groups,index_count,first_index;
    int32_t base_vertex;
} rv_compact_params_t;
_Static_assert(sizeof(rv_compact_params_t)==20&&offsetof(rv_compact_params_t,base_vertex)==16,"sealed push ABI");
_Static_assert(sizeof(VkDrawIndexedIndirectCommand)==20&&
    offsetof(VkDrawIndexedIndirectCommand,indexCount)==0&&offsetof(VkDrawIndexedIndirectCommand,instanceCount)==4&&
    offsetof(VkDrawIndexedIndirectCommand,firstIndex)==8&&offsetof(VkDrawIndexedIndirectCommand,vertexOffset)==12&&
    offsetof(VkDrawIndexedIndirectCommand,firstInstance)==16,"sealed indexed indirect ABI");

static const uint8_t rv_compact_slots[3][3]={{0,1,0},{1,2,4},{0,2,3}};
static const uint32_t rv_compact_slot_counts[3]={2,3,3};

static rhi_result_t rv_compact_limits(const void *state,rhi_compaction_limits_t *out)
{
    const rv_t *v=state;const VkPhysicalDeviceLimits *l=&v->limits;
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    memset(out,0,sizeof *out);
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(v->compact_epoch_exhausted||!(v->queue_info.queueFlags&VK_QUEUE_COMPUTE_BIT)||
       l->maxComputeWorkGroupSize[0]<RV_COMPACT_TILE||l->maxComputeWorkGroupInvocations<RV_COMPACT_TILE||
       l->maxComputeSharedMemorySize<RV_COMPACT_TILE*4u||l->maxPushConstantsSize<sizeof(rv_compact_params_t)||
       l->maxStorageBufferRange<RV_COMPACT_TILE*4u||l->maxBoundDescriptorSets<1||
       l->maxPerStageResources<3||l->maxPerStageDescriptorStorageBuffers<3||l->maxDescriptorSetStorageBuffers<3||
       !l->maxComputeWorkGroupCount[0])return RHI_ERROR_UNSUPPORTED;
    uint64_t max=(uint64_t)l->maxComputeWorkGroupCount[0]*RV_COMPACT_TILE;
    if(max>RHI_COMPACTED_DRAW_MAX_CANDIDATES)max=RHI_COMPACTED_DRAW_MAX_CANDIDATES;
    if(max>l->maxStorageBufferRange/4u)max=l->maxStorageBufferRange/4u;
    out->max_candidates=(uint32_t)max;out->max_plans=RV_COMPACT_PLANS;
    return RHI_OK;
}
static rv_compact_plan_t *rv_find_compact(rv_t *v,rhi_pipeline_t h)
{
    uint32_t i=(h&RHI_HANDLE_SLOT_MASK)-RV_COMPACT_SLOT_BASE;
    if(rv_handle_kind(h)!=RV_KIND_PIPELINE||i>=RV_COMPACT_PLANS)return NULL;
    rv_compact_plan_t *p=&v->compact[i];
    return p->generation&&!p->retire_mask&&p->generation==rv_handle_generation(h)?p:NULL;
}
static rhi_result_t rv_compact_index(rv_t *v,rhi_buffer_t h,uint32_t first,uint32_t count,rv_buffer_t **out)
{
    rv_buffer_t *b=rv_find_buffer(v,h);
    *out=NULL;
    if(!b||(h&RHI_HANDLE_SLOT_MASK)>=RV_PERSISTENT_BUFFER_CAPACITY)return RHI_ERROR_INVALID_HANDLE;
    /* Existing ordinary persistent indices keep their prior device-local
     * generation/range contract. Resident writable data cannot be a mesh
     * index source; raw legacy numeric handles do not prove global ownership. */
    if((b->access&&b->access!=RHI_STORAGE_READ)||(b->offset&3u)||
       (uint64_t)first+count>b->size/4u)return RHI_ERROR_INVALID_ARGUMENT;
    *out=b;return RHI_OK;
}
static rhi_result_t rv_compact_private_buffer(rv_t *v,rv_buffer_t *b,VkDeviceSize bytes,VkBufferUsageFlags usage)
{
    VkBufferCreateInfo create={.sType=VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,.size=bytes,
        .usage=VK_BUFFER_USAGE_STORAGE_BUFFER_BIT|usage,.sharingMode=VK_SHARING_MODE_EXCLUSIVE};
    rhi_result_t status=rv_vk_result(v,vkCreateBuffer(v->device,&create,NULL,&b->buffer),"compaction scratch buffer");
    if(status!=RHI_OK)return status;
    VkMemoryRequirements req;vkGetBufferMemoryRequirements(v->device,b->buffer,&req);
    status=rv_allocate_memory(v,&req,b->buffer,VK_NULL_HANDLE,VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
        VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,&b->memory,NULL);
    if(status!=RHI_OK)return status;
    status=rv_vk_result(v,vkBindBufferMemory(v->device,b->buffer,b->memory,0),"compaction scratch memory");
    if(status==RHI_OK)b->size=bytes;
    return status;
}
static rhi_result_t rv_compact_create_stage(rv_t *v,rv_compact_stage_t *s,uint32_t stage_id)
{
    const uint32_t *code[]={rv_compact_count_spv,rv_compact_scan_spv,rv_compact_scatter_spv};
    const size_t code_bytes[]={sizeof rv_compact_count_spv,sizeof rv_compact_scan_spv,sizeof rv_compact_scatter_spv};
    const uint32_t count=rv_compact_slot_counts[stage_id];
    VkDescriptorSetLayoutBinding bindings[3]={0};
    for(uint32_t i=0;i<count;++i)
        bindings[i]=(VkDescriptorSetLayoutBinding){rv_compact_slots[stage_id][i],VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,1,VK_SHADER_STAGE_COMPUTE_BIT,NULL};
    VkDescriptorSetLayoutCreateInfo set={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,.bindingCount=count,.pBindings=bindings};
    VkDescriptorPoolSize ps={VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,count*RV_FRAME_COUNT};
    VkDescriptorPoolCreateInfo pool={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,.maxSets=RV_FRAME_COUNT,.poolSizeCount=1,.pPoolSizes=&ps};
    VkPushConstantRange push={VK_SHADER_STAGE_COMPUTE_BIT,0,sizeof(rv_compact_params_t)};
    VkPipelineLayoutCreateInfo layout={.sType=VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,.setLayoutCount=1,.pSetLayouts=&s->bindings,
        .pushConstantRangeCount=1,.pPushConstantRanges=&push};
    VkDescriptorSetLayout layouts[RV_FRAME_COUNT];
    VkDescriptorSetAllocateInfo sets={.sType=VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,.descriptorSetCount=RV_FRAME_COUNT,.pSetLayouts=layouts};
    VkShaderModule shader=VK_NULL_HANDLE;
    VkShaderModuleCreateInfo module={.sType=VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,.codeSize=code_bytes[stage_id],.pCode=code[stage_id]};
    rhi_result_t status=rv_vk_result(v,vkCreateShaderModule(v->device,&module,NULL,&shader),"sealed compaction stage module");
    if(status!=RHI_OK)goto done;
    status=rv_vk_result(v,vkCreateDescriptorSetLayout(v->device,&set,NULL,&s->bindings),"compaction bindings");
    if(status!=RHI_OK)goto done;
    status=rv_vk_result(v,vkCreateDescriptorPool(v->device,&pool,NULL,&s->pool),"compaction descriptor pool");
    if(status!=RHI_OK)goto done;
    for(uint32_t i=0;i<RV_FRAME_COUNT;++i)layouts[i]=s->bindings;
    sets.descriptorPool=s->pool;
    status=rv_vk_result(v,vkAllocateDescriptorSets(v->device,&sets,s->sets),"compaction frame sets");
    if(status!=RHI_OK)goto done;
    status=rv_vk_result(v,vkCreatePipelineLayout(v->device,&layout,NULL,&s->layout),"compaction pipeline layout");
    if(status!=RHI_OK)goto done;
    VkComputePipelineCreateInfo create={.sType=VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,.layout=s->layout,
        .stage={.sType=VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,.stage=VK_SHADER_STAGE_COMPUTE_BIT,.module=shader,.pName="main"}};
    status=rv_vk_result(v,vkCreateComputePipelines(v->device,v->pipeline_cache,1,&create,NULL,&s->pipeline),"sealed compaction pipeline");
done:
    if(shader)vkDestroyShaderModule(v->device,shader,NULL);
    return status;
}
static rhi_result_t rv_compact_prepare(void *state,rhi_buffer_t indices,uint32_t count,
    uint32_t first,int32_t base,uint32_t capacity,rhi_pipeline_t *out)
{
    rv_t *v=state;rhi_compaction_limits_t limit;rv_buffer_t *index;
    rhi_result_t status;uint32_t pending,i,generation=0;
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    *out=0;
    if(v->frame_recording)return RHI_ERROR_INVALID_STATE;
    if(!count||!capacity||(uint64_t)first+count>UINT32_MAX)return RHI_ERROR_INVALID_ARGUMENT;
    if((status=rv_compact_limits(v,&limit))!=RHI_OK)return status;
    if(capacity>limit.max_candidates)return RHI_ERROR_LIMIT;
    if((status=rv_compact_index(v,indices,first,count,&index))!=RHI_OK)return status;
    if((status=rv_poll_resource_frames(v,&pending))!=RHI_OK)return status;
    for(i=0;i<RV_COMPACT_PLANS;++i)
        if(!v->compact[i].generation&&(generation=rv_resident_issue(&rv_compact_ids[i])))break;
    if(i==RV_COMPACT_PLANS)return RHI_ERROR_LIMIT;
    rv_compact_plan_t *p=&v->compact[i];
    for(uint32_t f=0;f<RV_FRAME_COUNT;++f){
        if((status=rv_compact_private_buffer(v,&p->frames[f].counts,RV_COMPACT_TILE*4u,0))!=RHI_OK||
           (status=rv_compact_private_buffer(v,&p->frames[f].offsets,RV_COMPACT_TILE*4u,0))!=RHI_OK||
           (status=rv_compact_private_buffer(v,&p->frames[f].args,sizeof(VkDrawIndexedIndirectCommand),VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT))!=RHI_OK)goto fail;
    }
    for(uint32_t stage=0;stage<3;++stage)
        if((status=rv_compact_create_stage(v,&p->stages[stage],stage))!=RHI_OK)goto fail;
    p->generation=generation;p->indices=indices;p->index_count=count;
    p->first_index=first;p->base_vertex=base;p->capacity=capacity;
    *out=rv_make_handle(generation,RV_KIND_PIPELINE,RV_COMPACT_SLOT_BASE+i);
    return RHI_OK;
fail:
    /* Preparation has never recorded or submitted GPU commands. */
    rv_drop_compact(v,p);return status;
}
static VkBufferMemoryBarrier2 rv_compact_barrier(const rv_buffer_t *b,VkPipelineStageFlags2 src,VkAccessFlags2 sa,
    VkPipelineStageFlags2 dst,VkAccessFlags2 da)
{
    return (VkBufferMemoryBarrier2){.sType=VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2,
        .srcStageMask=src,.srcAccessMask=sa,.dstStageMask=dst,.dstAccessMask=da,
        .srcQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,.dstQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED,
        .buffer=b->buffer,.offset=b->offset,.size=b->size};
}
static void rv_compact_barriers(VkCommandBuffer cmd,uint32_t count,const VkBufferMemoryBarrier2 *barriers)
{
    const VkDependencyInfo info={.sType=VK_STRUCTURE_TYPE_DEPENDENCY_INFO,.bufferMemoryBarrierCount=count,.pBufferMemoryBarriers=barriers};
    vkCmdPipelineBarrier2(cmd,&info);
}
static void rv_compact_record_stage(rv_t *v,rv_compact_stage_t *s,uint32_t id,
    const VkDescriptorBufferInfo infos[5],const rv_compact_params_t *params,uint32_t groups)
{
    VkDescriptorSet set=s->sets[v->frame_index];
    VkWriteDescriptorSet writes[3]={0};
    for(uint32_t i=0;i<rv_compact_slot_counts[id];++i){
        uint32_t slot=rv_compact_slots[id][i];
        writes[i]=(VkWriteDescriptorSet){.sType=VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,.dstSet=set,.dstBinding=slot,
            .descriptorCount=1,.descriptorType=VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,.pBufferInfo=&infos[slot]};
    }
    vkUpdateDescriptorSets(v->device,rv_compact_slot_counts[id],writes,0,NULL);
    VkCommandBuffer cmd=v->frames[v->frame_index].cmd;
    vkCmdBindPipeline(cmd,VK_PIPELINE_BIND_POINT_COMPUTE,s->pipeline);
    vkCmdBindDescriptorSets(cmd,VK_PIPELINE_BIND_POINT_COMPUTE,s->layout,0,1,&set,0,NULL);
    vkCmdPushConstants(cmd,s->layout,VK_SHADER_STAGE_COMPUTE_BIT,0,sizeof *params,params);
    vkCmdDispatch(cmd,groups,1,1);
}
static rhi_result_t rv_compact_indices(void *state,rhi_pipeline_t handle,rhi_buffer_t mask_handle,
    rhi_buffer_t visible_handle,uint32_t count)
{
    rv_t *v=state;rv_buffer_t *index;rhi_result_t status;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(!v->frame_recording||v->target_active||v->swap_pass_active)return RHI_ERROR_INVALID_STATE;
    if(v->compact_epoch_exhausted||!v->compact_epoch)return RHI_ERROR_LIMIT;
    rv_compact_plan_t *p=rv_find_compact(v,handle);
    if(!p)return RHI_ERROR_INVALID_HANDLE;
    if(p->compact_epoch==v->compact_epoch)return RHI_ERROR_INVALID_STATE;
    if(count>p->capacity)return RHI_ERROR_LIMIT;
    if(!mask_handle||!visible_handle||mask_handle==visible_handle||
       mask_handle==p->indices||visible_handle==p->indices)return RHI_ERROR_INVALID_ARGUMENT;
    if((status=rv_compact_index(v,p->indices,p->first_index,p->index_count,&index))!=RHI_OK)return status;
    rv_buffer_t *mask=rv_find_buffer(v,mask_handle),*visible=rv_find_buffer(v,visible_handle);
    if(!mask||!visible||!mask->access||!visible->access||
       mask->generation<RV_RESIDENT_GENERATION_BASE||mask->generation>=RV_RESIDENT_GENERATION_BASE+RV_RESIDENT_GENERATIONS||
       visible->generation<RV_RESIDENT_GENERATION_BASE||visible->generation>=RV_RESIDENT_GENERATION_BASE+RV_RESIDENT_GENERATIONS)
        return RHI_ERROR_INVALID_HANDLE;
    VkDeviceSize mask_bytes=(VkDeviceSize)(count?count:1u)*4u,visible_bytes=(VkDeviceSize)p->capacity*4u;
    VkDeviceSize align=v->limits.minStorageBufferOffsetAlignment;
    if(!(mask->access&RHI_STORAGE_READ)||(visible->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE))||
       mask_bytes>mask->size||visible_bytes>visible->size||
       (align&&(mask->offset%align||visible->offset%align)))return RHI_ERROR_INVALID_ARGUMENT;
    const uint32_t groups=(count+RV_COMPACT_TILE-1u)/RV_COMPACT_TILE;
    rv_compact_frame_t *f=&p->frames[v->frame_index];
    VkCommandBuffer cmd=v->frames[v->frame_index].cmd;
    const rv_compact_params_t params={count,groups,p->index_count,p->first_index,p->base_vertex};
    const VkDescriptorBufferInfo infos[5]={
        {mask->buffer,mask->offset,mask_bytes},{f->counts.buffer,0,f->counts.size},
        {f->offsets.buffer,0,f->offsets.size},{visible->buffer,visible->offset,visible_bytes},
        {f->args.buffer,0,f->args.size}};
    const VkAccessFlags2 rw=VK_ACCESS_2_MEMORY_READ_BIT|VK_ACCESS_2_MEMORY_WRITE_BIT;
    const VkPipelineStageFlags2 all=VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,compute=VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT;
    const VkAccessFlags2 read=VK_ACCESS_2_SHADER_STORAGE_READ_BIT,write=VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT;
    VkBufferMemoryBarrier2 before[5]={
        rv_compact_barrier(mask,all,rw,compute,read),
        rv_compact_barrier(visible,all,rw,compute,write),
        rv_compact_barrier(&f->counts,all,rw,compute,write|read),
        rv_compact_barrier(&f->offsets,all,rw,compute,write|read),
        rv_compact_barrier(&f->args,all,rw,compute,write)};
    rv_compact_barriers(cmd,5,before);
    if(groups){
        rv_compact_record_stage(v,&p->stages[0],0,infos,&params,groups);
        VkBufferMemoryBarrier2 b=rv_compact_barrier(&f->counts,compute,write,compute,read);
        rv_compact_barriers(cmd,1,&b);
    }
    /* Always execute scan, including N=0. It writes all five private command
     * words and the exact zero instance count without reading stale counts. */
    rv_compact_record_stage(v,&p->stages[1],1,infos,&params,1);
    if(groups){
        VkBufferMemoryBarrier2 b=rv_compact_barrier(&f->offsets,compute,write,compute,read);
        rv_compact_barriers(cmd,1,&b);
        rv_compact_record_stage(v,&p->stages[2],2,infos,&params,groups);
    }
    VkBufferMemoryBarrier2 after[2]={
        rv_compact_barrier(&f->args,compute,write,VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT,VK_ACCESS_2_INDIRECT_COMMAND_READ_BIT),
        rv_compact_barrier(visible,compute,write,all,rw)};
    rv_compact_barriers(cmd,groups?2u:1u,after);
    p->visible=visible_handle;p->compact_epoch=v->compact_epoch;
    visible->compact_owner=handle;visible->compact_epoch=v->compact_epoch;
    return RHI_OK;
}
static rhi_result_t rv_compact_draw(void *state,rhi_pipeline_t handle,uint32_t offset)
{
    rv_t *v=state;rv_buffer_t *index;rhi_result_t status;
    if(v->failed||v->resources.transfer_pending)return RHI_ERROR_BACKEND;
    if(!v->frame_recording||(!v->target_active&&!v->swap_pass_active)||!v->active_pipeline)return RHI_ERROR_INVALID_STATE;
    if(v->compact_epoch_exhausted||!v->compact_epoch)return RHI_ERROR_LIMIT;
    rv_compact_plan_t *p=rv_find_compact(v,handle);
    if(!p)return RHI_ERROR_INVALID_HANDLE;
    if(p->compact_epoch!=v->compact_epoch||p->draw_epoch==v->compact_epoch)return RHI_ERROR_INVALID_STATE;
    if((status=rv_compact_index(v,p->indices,p->first_index,p->index_count,&index))!=RHI_OK)return status;
    rv_buffer_t *visible=rv_find_buffer(v,p->visible);
    if(!visible)return RHI_ERROR_INVALID_HANDLE;
    if(visible->compact_owner!=handle||visible->compact_epoch!=v->compact_epoch)return RHI_ERROR_INVALID_STATE;
    rv_pipeline_t *pipeline=v->active_pipeline;
    if(pipeline->mesh||v->push_size!=pipeline->push_size||(offset&3u)||
       offset>v->push_size||v->push_size-offset<sizeof(uint32_t))return RHI_ERROR_INVALID_ARGUMENT;
    uint32_t bound=0,reflected=0;
    memcpy(&bound,v->push_data+offset,sizeof bound);
    for(uint32_t i=0;i<pipeline->auto_bind_count;++i)
        if(pipeline->auto_bind[i].push_offset==offset&&pipeline->auto_bind[i].resource_type==RHI_RESOURCE_BUFFER)++reflected;
    if(reflected!=1||bound!=p->visible)return RHI_ERROR_INVALID_ARGUMENT;
    status=rv_record_draw(v,p->index_count,p->first_index,0,index,p->base_vertex,1,0,p->frames[v->frame_index].args.buffer);
    if(status==RHI_OK)p->draw_epoch=v->compact_epoch;
    return status;
}
static rhi_result_t rv_compact_destroy(void *state,rhi_pipeline_t handle)
{
    rv_t *v=state;uint32_t pending;
    if(v->frame_recording)return RHI_ERROR_INVALID_STATE;
    rv_compact_plan_t *p=rv_find_compact(v,handle);
    if(!p)return RHI_ERROR_INVALID_HANDLE;
    rhi_result_t status=rv_poll_resource_frames(v,&pending);if(status!=RHI_OK)return status;
    if(pending){p->retire_mask=pending;++v->retired_compact;}
    else rv_drop_compact(v,p);
    return RHI_OK;
}
static const rhi_compacted_draw_backend_t rv_compacted_backend={
    RHI_COMPACTED_DRAW_TABLE_VERSION,rv_compact_limits,rv_compact_prepare,
    rv_compact_indices,rv_compact_draw,rv_compact_destroy};
