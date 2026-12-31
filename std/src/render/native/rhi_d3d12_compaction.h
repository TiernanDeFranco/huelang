/* Provider-owned sealed DXIL stages. The public API cannot supply command
 * shader code or expose the private indirect argument as a Buffer handle. */
#include "rhi_d3d12_compaction_code.h"

static_assert(sizeof(D3D12_DRAW_INDEXED_ARGUMENTS)==20&&
    offsetof(D3D12_DRAW_INDEXED_ARGUMENTS,IndexCountPerInstance)==0&&
    offsetof(D3D12_DRAW_INDEXED_ARGUMENTS,InstanceCount)==4&&
    offsetof(D3D12_DRAW_INDEXED_ARGUMENTS,StartIndexLocation)==8&&
    offsetof(D3D12_DRAW_INDEXED_ARGUMENTS,BaseVertexLocation)==12&&
    offsetof(D3D12_DRAW_INDEXED_ARGUMENTS,StartInstanceLocation)==16);
struct CompactBinding {UINT slot;bool write;};
static constexpr CompactBinding compact_bindings[3][3]={
    {{0,false},{1,true},{0,false}},{{1,false},{2,true},{4,true}},{{0,false},{2,false},{3,true}}};
static constexpr UINT compact_binding_count[3]={2,3,3},compact_stage_offset[3]={0,2,5};
static_assert(compact_stage_offset[2]+compact_binding_count[2]==compact_stage_descriptors);
static rhi_result_t compact_limits(const void*state,rhi_compaction_limits_t*out){
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out={};
    const auto*d=static_cast<const Device*>(state);
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(d->compact_epoch_exhausted)return RHI_ERROR_UNSUPPORTED;
    // Existing native device selection requires FL12+, binding tier 3 and
    // SM6.0. The sealed 256 threads, 1024B shared memory and 256 groups
    // fit that profile. Descriptor space is fixed at device construction.
    *out={RHI_COMPACTED_DRAW_MAX_CANDIDATES,compact_plans};return RHI_OK;
}
static CompactPlan*find_compact(Device*d,rhi_pipeline_t h){
    UINT i=(h&RHI_HANDLE_SLOT_MASK)-compact_slot_base;
    if(!h||i>=compact_plans||((h>>kind_shift)&3)!=pipeline_kind)return nullptr;
    auto&p=d->compact[i];return p.live&&p.generation==(h>>generation_shift)?&p:nullptr;
}
static rhi_result_t compact_index(Device*d,rhi_buffer_t h,uint32_t first,uint32_t count,Buffer**out){
    *out=nullptr;auto*b=find(d->buffer_slot,buffer_kind,h);
    if(!b||b->transient||(h&RHI_HANDLE_SLOT_MASK)>=persistent_buffers)return RHI_ERROR_INVALID_HANDLE;
    // Ordinary persistent indices retain the existing local raw-generation
    // and adjusted-vertex-index contract. Resident writable indices are not
    // eligible. Legacy IDs do not prove global device ownership.
    if((b->access&&b->access!=RHI_STORAGE_READ)||(b->offset&3u)||b->size>UINT_MAX||
       (uint64_t)first+count>b->size/4u)return RHI_ERROR_INVALID_ARGUMENT;
    *out=b;return RHI_OK;
}
static rhi_result_t compact_private(Device*d,UINT bytes,D3D12_RESOURCE_STATES initial,ComPtr<ID3D12Resource>&out){
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);auto desc=buffer(bytes);
    desc.Flags=D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    return error(d,d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&desc,initial,nullptr,IID_PPV_ARGS(&out)),
        "compaction private storage");
}
static rhi_result_t compact_create_stage(Device*d,CompactStage&s,UINT id){
    static const uint32_t*const code[]={d3d_compact_count_dxil,d3d_compact_scan_dxil,d3d_compact_scatter_dxil};
    static constexpr size_t bytes[]={sizeof d3d_compact_count_dxil,sizeof d3d_compact_scan_dxil,sizeof d3d_compact_scatter_dxil};
    D3D12_DESCRIPTOR_RANGE ranges[3]{};
    for(UINT i=0;i<compact_binding_count[id];++i){
        const auto b=compact_bindings[id][i];
        ranges[i].RangeType=b.write?D3D12_DESCRIPTOR_RANGE_TYPE_UAV:D3D12_DESCRIPTOR_RANGE_TYPE_SRV;
        ranges[i].NumDescriptors=1;ranges[i].BaseShaderRegister=b.slot;ranges[i].RegisterSpace=0;
        ranges[i].OffsetInDescriptorsFromTableStart=i;
    }
    D3D12_ROOT_PARAMETER params[2]{};
    // DXIL cbuffer b0 is exactly 20 logical bytes (offsets 0/4/8/12/16).
    // Supply both physical 16-byte cbuffer registers, zeroing unused lanes.
    params[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    params[0].Constants={0,0,8};params[0].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    params[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    params[1].DescriptorTable={compact_binding_count[id],ranges};params[1].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    D3D12_ROOT_SIGNATURE_DESC root{};root.NumParameters=2;root.pParameters=params;
    ComPtr<ID3DBlob> blob,messages;
    HRESULT hr=D3D12SerializeRootSignature(&root,D3D_ROOT_SIGNATURE_VERSION_1,&blob,&messages);
    if(FAILED(hr))return error(d,hr,"compaction root serialization");
    hr=d->device->CreateRootSignature(0,blob->GetBufferPointer(),blob->GetBufferSize(),IID_PPV_ARGS(&s.root));
    if(FAILED(hr))return error(d,hr,"compaction root");
    D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};ps.pRootSignature=s.root.Get();ps.CS={code[id],bytes[id]};
    hr=d->device->CreateComputePipelineState(&ps,IID_PPV_ARGS(&s.state));
    return error(d,hr,"sealed compaction pipeline");
}
static rhi_result_t compact_prepare(void*state,rhi_buffer_t indices,uint32_t count,uint32_t first,
    int32_t base,uint32_t capacity,rhi_pipeline_t*out){
    auto*d=static_cast<Device*>(state);
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out=0;
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(d->recording)return RHI_ERROR_INVALID_STATE;
    if(!count||!capacity||(uint64_t)first+count>UINT32_MAX)return RHI_ERROR_INVALID_ARGUMENT;
    rhi_compaction_limits_t limit;auto rc=compact_limits(d,&limit);if(rc)return rc;
    if(capacity>limit.max_candidates)return RHI_ERROR_LIMIT;
    Buffer*index=nullptr;if((rc=compact_index(d,indices,first,count,&index)))return rc;
    UINT i;uint32_t generation=0;
    for(i=0;i<compact_plans;++i)
        if(!d->compact[i].live&&!d->compact[i].signature&&(generation=issue_resident(compact_plan_ids[i])))break;
    if(i==compact_plans)return RHI_ERROR_LIMIT;
    // All ownership remains local until preparation succeeds. No command
    // list has referenced these resources, so RAII is safe on every error.
    CompactPlan p;
    for(auto&f:p.flight){
        if((rc=compact_private(d,compact_tile*4u,D3D12_RESOURCE_STATE_GENERIC_READ,f.counts))||
           (rc=compact_private(d,compact_tile*4u,D3D12_RESOURCE_STATE_GENERIC_READ,f.offsets))||
           (rc=compact_private(d,sizeof(D3D12_DRAW_INDEXED_ARGUMENTS),D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,f.args)))return rc;
    }
    for(UINT stage=0;stage<3;++stage)if((rc=compact_create_stage(d,p.stages[stage],stage)))return rc;
    D3D12_INDIRECT_ARGUMENT_DESC arg{};arg.Type=D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED;
    D3D12_COMMAND_SIGNATURE_DESC sig{};sig.ByteStride=sizeof(D3D12_DRAW_INDEXED_ARGUMENTS);sig.NumArgumentDescs=1;sig.pArgumentDescs=&arg;
    HRESULT hr=d->device->CreateCommandSignature(&sig,nullptr,IID_PPV_ARGS(&p.signature));
    if(FAILED(hr))return error(d,hr,"sealed indexed command signature");
    p.generation=generation;p.live=true;p.indices=indices;p.index_count=count;p.first_index=first;p.base_vertex=base;p.capacity=capacity;
    d->compact[i]=std::move(p);*out=handle(pipeline_kind,compact_slot_base+i,generation);return RHI_OK;
}
struct CompactView {ID3D12Resource*resource;UINT64 offset;UINT bytes;};
static void compact_record_stage(Device*d,CompactPlan&p,UINT id,const CompactView views[5],const UINT params[8],UINT groups){
    // Eight disjoint descriptors per plan per fence-complete flight slot:
    // count 2, scan 3, scatter 3. All original graphics/resident offsets
    // and heap identity are unchanged; no allocation or heap switch here.
    const auto plan=static_cast<UINT>(&p-d->compact.data());
    const UINT base=compact_heap_base+(plan*frames+d->current)*compact_stage_descriptors+compact_stage_offset[id];
    for(UINT i=0;i<compact_binding_count[id];++i){
        const auto b=compact_bindings[id][i];const auto&v=views[b.slot];
        auto dest=cpu(d->resource_heap.Get(),base+i,d->resource_stride);
        if(b.write){
            D3D12_UNORDERED_ACCESS_VIEW_DESC u{};u.Format=DXGI_FORMAT_R32_TYPELESS;u.ViewDimension=D3D12_UAV_DIMENSION_BUFFER;
            u.Buffer.FirstElement=v.offset/4;u.Buffer.NumElements=v.bytes/4;u.Buffer.Flags=D3D12_BUFFER_UAV_FLAG_RAW;
            d->device->CreateUnorderedAccessView(v.resource,nullptr,&u,dest);
        }else{
            D3D12_SHADER_RESOURCE_VIEW_DESC vdesc{};vdesc.Format=DXGI_FORMAT_R32_TYPELESS;vdesc.ViewDimension=D3D12_SRV_DIMENSION_BUFFER;
            vdesc.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            vdesc.Buffer.FirstElement=v.offset/4;vdesc.Buffer.NumElements=v.bytes/4;vdesc.Buffer.Flags=D3D12_BUFFER_SRV_FLAG_RAW;
            d->device->CreateShaderResourceView(v.resource,&vdesc,dest);
        }
    }
    auto gpu=d->resource_heap->GetGPUDescriptorHandleForHeapStart();gpu.ptr+=UINT64(base)*d->resource_stride;
    auto&s=p.stages[id];d->cmd->SetComputeRootSignature(s.root.Get());d->cmd->SetComputeRoot32BitConstants(0,8,params,0);
    d->cmd->SetComputeRootDescriptorTable(1,gpu);d->cmd->SetPipelineState(s.state.Get());d->cmd->Dispatch(groups,1,1);
}
static rhi_result_t compact_indices(void*state,rhi_pipeline_t h,rhi_buffer_t mask_handle,rhi_buffer_t visible_handle,uint32_t count){
    auto*d=static_cast<Device*>(state);
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(!d->recording||d->active_target||d->swap_active)return RHI_ERROR_INVALID_STATE;
    if(d->compact_epoch_exhausted||!d->compact_epoch)return RHI_ERROR_LIMIT;
    auto*p=find_compact(d,h);if(!p)return RHI_ERROR_INVALID_HANDLE;
    if(p->compact_epoch==d->compact_epoch)return RHI_ERROR_INVALID_STATE;
    if(count>p->capacity)return RHI_ERROR_LIMIT;
    if(!mask_handle||!visible_handle||mask_handle==visible_handle||mask_handle==p->indices||visible_handle==p->indices)return RHI_ERROR_INVALID_ARGUMENT;
    Buffer*index=nullptr;auto rc=compact_index(d,p->indices,p->first_index,p->index_count,&index);if(rc)return rc;
    auto*mask=find(d->buffer_slot,buffer_kind,mask_handle);auto*visible=find(d->buffer_slot,buffer_kind,visible_handle);
    if(!mask||!visible||mask->transient||visible->transient||!mask->access||!visible->access||
       mask->generation<resident_generation_base||mask->generation>generation_max||
       visible->generation<resident_generation_base||visible->generation>generation_max)return RHI_ERROR_INVALID_HANDLE;
    const UINT mask_bytes=(count?count:1u)*4u,visible_bytes=p->capacity*4u;
    if(!(mask->access&RHI_STORAGE_READ)||visible->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE)||
       mask_bytes>mask->size||visible_bytes>visible->size||(mask->offset&15u)||(visible->offset&15u))return RHI_ERROR_INVALID_ARGUMENT;
    const UINT groups=(count+compact_tile-1u)/compact_tile;
    const UINT params[8]={count,groups,p->index_count,p->first_index,static_cast<UINT>(p->base_vertex),0,0,0};
    auto&f=p->flight[d->current];
    const CompactView views[5]={
        {mask->data.Get(),mask->offset,mask_bytes},{f.counts.Get(),0,compact_tile*4u},{f.offsets.Get(),0,compact_tile*4u},
        {visible->data.Get(),visible->offset,visible_bytes},{f.args.Get(),0,sizeof(D3D12_DRAW_INDEXED_ARGUMENTS)}};
    constexpr auto read=D3D12_RESOURCE_STATE_GENERIC_READ,uav=D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        indirect=D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT;
    if(groups){
        transition(d,f.counts.Get(),read,uav);compact_record_stage(d,*p,0,views,params,groups);
        transition(d,f.counts.Get(),uav,read);
    }
    // The mandatory scan initializes every command word, including zero
    // count. It conditionally reads no tile counts when there are no groups.
    transition(d,f.offsets.Get(),read,uav);transition(d,f.args.Get(),indirect,uav);
    compact_record_stage(d,*p,1,views,params,1);
    transition(d,f.offsets.Get(),uav,read);transition(d,f.args.Get(),uav,indirect);
    if(groups){
        transition(d,visible->data.Get(),read,uav);compact_record_stage(d,*p,2,views,params,groups);
        transition(d,visible->data.Get(),uav,read);
    }
    p->visible=visible_handle;p->compact_epoch=d->compact_epoch;
    visible->compact_owner=h;visible->compact_epoch=d->compact_epoch;return RHI_OK;
}
static rhi_result_t compact_draw(void*state,rhi_pipeline_t h,uint32_t offset){
    auto*d=static_cast<Device*>(state);
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(!d->recording||(!d->active_target&&!d->swap_active)||!d->active_pipeline||!d->pushed)return RHI_ERROR_INVALID_STATE;
    if(d->compact_epoch_exhausted||!d->compact_epoch)return RHI_ERROR_LIMIT;
    auto*p=find_compact(d,h);if(!p)return RHI_ERROR_INVALID_HANDLE;
    if(p->compact_epoch!=d->compact_epoch||p->draw_epoch==d->compact_epoch)return RHI_ERROR_INVALID_STATE;
    Buffer*index=nullptr;auto rc=compact_index(d,p->indices,p->first_index,p->index_count,&index);if(rc)return rc;
    auto*visible=find(d->buffer_slot,buffer_kind,p->visible);if(!visible)return RHI_ERROR_INVALID_HANDLE;
    if(visible->compact_owner!=h||visible->compact_epoch!=d->compact_epoch)return RHI_ERROR_INVALID_STATE;
    auto*shader=d->active_pipeline;
    if((offset&3u)||offset>shader->push_size||shader->push_size-offset<sizeof(uint32_t))return RHI_ERROR_INVALID_ARGUMENT;
    UINT reflected=0;
    for(UINT i=0;i<shader->binding_count;++i)
        if(shader->bindings[i].push_offset==offset&&shader->bindings[i].resource_type==RHI_RESOURCE_BUFFER)++reflected;
    if(reflected!=1||d->push[offset/4]!=p->visible)return RHI_ERROR_INVALID_ARGUMENT;
    D3D12_INDEX_BUFFER_VIEW view{index->data->GetGPUVirtualAddress()+index->offset,(UINT)index->size,DXGI_FORMAT_R32_UINT};
    d->cmd->IASetIndexBuffer(&view);
    // Exactly one command; only its GPU-generated instance count varies.
    // No count buffer, caller-controlled indirect data or host readback.
    d->cmd->ExecuteIndirect(p->signature.Get(),1,p->flight[d->current].args.Get(),0,nullptr,0);
    p->draw_epoch=d->compact_epoch;return RHI_OK;
}
static rhi_result_t compact_destroy(void*state,rhi_pipeline_t h){
    auto*d=static_cast<Device*>(state);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(d->recording)return RHI_ERROR_INVALID_STATE;
    auto*p=find_compact(d,h);if(!p)return RHI_ERROR_INVALID_HANDLE;
    defer(d,*p);return RHI_OK;
}
static const rhi_compacted_draw_backend_t compacted_ops={RHI_COMPACTED_DRAW_TABLE_VERSION,
    compact_limits,compact_prepare,compact_indices,compact_draw,compact_destroy};
