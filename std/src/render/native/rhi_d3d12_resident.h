/* Resident commands use the existing graphics command list and heap. All
 * per-dispatch descriptor space is fixed at device creation; no heap switch. */
static uint32_t issue_resident(std::atomic<uint32_t>&counter){
    uint32_t old=counter.load(std::memory_order_relaxed);
    while(old<resident_generations)if(counter.compare_exchange_weak(old,old+1,std::memory_order_relaxed))return resident_generation_base+old;
    return 0;
}
static rhi_result_t resident_limits(const void*state,rhi_resident_limits_t*out){
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out={};const auto*d=static_cast<const Device*>(state);
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    // Device selection already requires real FL12+, resource binding tier 3
    // and shader model 6.0. These are conservative within those limits.
    *out={RHI_RESIDENT_MAX_BINDINGS,RHI_RESIDENT_MAX_STORAGE_BYTES,RHI_RESIDENT_MAX_WORKGROUP_SIZE,RHI_RESIDENT_MAX_GROUPS,resident_pipelines,resident_dispatches};return RHI_OK;
}
static rhi_result_t resident_storage(void*state,const rhi_storage_desc_t*desc,rhi_buffer_t*out){
    auto*d=static_cast<Device*>(state);if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out=0;
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;if(d->recording)return RHI_ERROR_INVALID_STATE;
    if(!d->graphics.can_submit())return RHI_ERROR_LIMIT;
    if(!desc||!desc->size||(desc->size&3u)||(desc->access!=RHI_STORAGE_READ&&desc->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE)))return RHI_ERROR_INVALID_ARGUMENT;
    if(desc->size>RHI_RESIDENT_MAX_STORAGE_BYTES)return RHI_ERROR_LIMIT;
    uint32_t generation=0;unsigned i=UINT_MAX;
    for(unsigned attempt=0;attempt<2&&i==UINT_MAX;++attempt){
        for(unsigned slot=0;slot<persistent_buffers;++slot)if(!d->buffer_slot[slot].live&&!d->buffer_slot[slot].data&&(generation=issue_resident(resident_buffer_ids[slot]))){i=slot;break;}
        if(i==UINT_MAX&&attempt==0&&d->pending_count){auto rc=drain_pending(d);if(rc)return rc;}else break;
    }
    if(i==UINT_MAX)return RHI_ERROR_LIMIT;
    Buffer b;b.generation=generation;b.ordinary_generation=d->buffer_slot[i].generation;b.access=desc->access;b.size=desc->size;
    ComPtr<ID3D12Resource> staging;auto rc=upload_bytes(d,desc->data,desc->size,staging);if(rc)return rc;
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);auto native=buffer(desc->size);
    if(b.access&RHI_STORAGE_WRITE)native.Flags=D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    HRESULT hr=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&native,D3D12_RESOURCE_STATE_COPY_DEST,nullptr,IID_PPV_ARGS(&b.data));
    if(FAILED(hr))return error(d,hr,"resident storage");
    if((rc=begin_recording(d,false)))return rc;
    // The existing accepted-fence transfer ownership protects both objects,
    // even if Execute succeeded and Signal/wait could not establish completion.
    auto&owned=d->frame[d->current].transfer;owned[0]=staging;owned[1]=b.data;
    d->cmd->CopyBufferRegion(b.data.Get(),0,staging.Get(),0,b.size);
    transition(d,b.data.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_GENERIC_READ);
    if((rc=end_frame(d))||(rc=idle(d)))return rc;
    owned={};b.live=true;buffer_srv(d,i,b);d->buffer_slot[i]=std::move(b);*out=handle(buffer_kind,i,generation);return RHI_OK;
}
static ResidentPipeline*find_resident(Device*d,rhi_pipeline_t h){
    unsigned i=(h&RHI_HANDLE_SLOT_MASK)-pipelines-compute_kernels;
    if(!h||i>=resident_pipelines||((h>>kind_shift)&3)!=pipeline_kind)return nullptr;
    auto&k=d->resident[i];return k.live&&k.generation==(h>>generation_shift)?&k:nullptr;
}
static rhi_result_t resident_pipeline(void*state,const uint32_t*words,size_t bytes,rhi_pipeline_t*out){
    auto*d=static_cast<Device*>(state);if(!out)return RHI_ERROR_INVALID_ARGUMENT;*out=0;
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;if(d->recording)return RHI_ERROR_INVALID_STATE;
    rhi_resident_packet_t p;auto rc=rhi_resident_parse_packet(words,bytes,&p);if(rc)return rc;
    if(p.backend!=RHI_RESIDENT_BACKEND_D3D12)return RHI_ERROR_UNSUPPORTED;
    if(!hue_d3d12_resident_packet(&p))return RHI_ERROR_INVALID_ARGUMENT;
    unsigned i=UINT_MAX;uint32_t generation=0;
    for(unsigned attempt=0;attempt<2&&i==UINT_MAX;++attempt){
        for(unsigned slot=0;slot<resident_pipelines;++slot)if(!d->resident[slot].live&&!d->resident[slot].state&&!d->resident[slot].root&&(generation=issue_resident(resident_pipeline_ids[slot]))){i=slot;break;}
        if(i==UINT_MAX&&attempt==0&&d->pending_count){rc=drain_pending(d);if(rc)return rc;}else break;
    }
    if(i==UINT_MAX)return RHI_ERROR_LIMIT;
    ResidentPipeline k;k.generation=generation;k.binding_count=p.binding_count;k.groups=p.group_count;
    D3D12_DESCRIPTOR_RANGE ranges[RHI_RESIDENT_MAX_BINDINGS]{};
    for(uint32_t n=0;n<p.binding_count;++n){const auto&b=p.bindings[n];k.binding[n]=b;ranges[n].RangeType=(b.access&RHI_STORAGE_WRITE)?D3D12_DESCRIPTOR_RANGE_TYPE_UAV:D3D12_DESCRIPTOR_RANGE_TYPE_SRV;ranges[n].NumDescriptors=1;ranges[n].BaseShaderRegister=n;ranges[n].RegisterSpace=0;ranges[n].OffsetInDescriptorsFromTableStart=n;}
    D3D12_ROOT_PARAMETER param{};param.ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;param.DescriptorTable={p.binding_count,ranges};param.ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    D3D12_ROOT_SIGNATURE_DESC root{};root.NumParameters=1;root.pParameters=&param;
    ComPtr<ID3DBlob> blob,messages;HRESULT hr=D3D12SerializeRootSignature(&root,D3D_ROOT_SIGNATURE_VERSION_1,&blob,&messages);
    if(FAILED(hr))return error(d,hr,"resident root serialization");
    hr=d->device->CreateRootSignature(0,blob->GetBufferPointer(),blob->GetBufferSize(),IID_PPV_ARGS(&k.root));if(FAILED(hr))return error(d,hr,"resident root");
    D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};ps.pRootSignature=k.root.Get();ps.CS={p.code,p.code_bytes};
    hr=d->device->CreateComputePipelineState(&ps,IID_PPV_ARGS(&k.state));if(FAILED(hr))return error(d,hr,"resident pipeline");
    k.live=true;d->resident[i]=std::move(k);*out=handle(pipeline_kind,pipelines+compute_kernels+i,generation);return RHI_OK;
}
static rhi_result_t resident_dispatch(void*state,rhi_pipeline_t h,const rhi_buffer_t*handles,uint32_t count,uint32_t groups){
    auto*d=static_cast<Device*>(state);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(!d->recording||d->active_target||d->swap_active)return RHI_ERROR_INVALID_STATE;
    auto*k=find_resident(d,h);if(!k)return RHI_ERROR_INVALID_HANDLE;
    if(!handles||(reinterpret_cast<uintptr_t>(handles)&3u)||count!=k->binding_count||groups!=k->groups)return RHI_ERROR_INVALID_ARGUMENT;
    if(d->resident_cursor>=resident_dispatches)return RHI_ERROR_LIMIT;
    Buffer*slots[RHI_RESIDENT_MAX_BINDINGS]{};
    for(uint32_t i=0;i<count;++i){auto*b=find(d->buffer_slot,buffer_kind,handles[i]);const auto&role=k->binding[i];
        if(!b||b->transient||!b->access||b->generation<resident_generation_base||b->generation>generation_max)return RHI_ERROR_INVALID_HANDLE;
        if(b->size<role.min_bytes||(b->access&role.access)!=role.access||(b->offset&15u))return RHI_ERROR_INVALID_ARGUMENT;
        for(uint32_t j=0;j<i;++j)if(handles[j]==handles[i]&&((role.access|k->binding[j].access)&RHI_STORAGE_WRITE))return RHI_ERROR_INVALID_ARGUMENT;
        slots[i]=b;
    }
    // No commands or descriptor writes were made until every binding passed.
    UINT base=buffers+textures+(d->current*resident_dispatches+d->resident_cursor)*RHI_RESIDENT_MAX_BINDINGS;++d->resident_cursor;
    for(uint32_t i=0;i<count;++i){auto*b=slots[i];const auto&role=k->binding[i];auto dest=cpu(d->resource_heap.Get(),base+i,d->resource_stride);
        if(role.access&RHI_STORAGE_WRITE){
            D3D12_UNORDERED_ACCESS_VIEW_DESC u{};u.Format=DXGI_FORMAT_R32_TYPELESS;u.ViewDimension=D3D12_UAV_DIMENSION_BUFFER;u.Buffer.FirstElement=b->offset/4;u.Buffer.NumElements=role.min_bytes/4;u.Buffer.Flags=D3D12_BUFFER_UAV_FLAG_RAW;
            d->device->CreateUnorderedAccessView(b->data.Get(),nullptr,&u,dest);transition(d,b->data.Get(),D3D12_RESOURCE_STATE_GENERIC_READ,D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }else{
            D3D12_SHADER_RESOURCE_VIEW_DESC v{};v.Format=DXGI_FORMAT_R32_TYPELESS;v.ViewDimension=D3D12_SRV_DIMENSION_BUFFER;v.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;v.Buffer.FirstElement=b->offset/4;v.Buffer.NumElements=role.min_bytes/4;v.Buffer.Flags=D3D12_BUFFER_SRV_FLAG_RAW;
            d->device->CreateShaderResourceView(b->data.Get(),&v,dest);
        }
    }
    auto gpu=d->resource_heap->GetGPUDescriptorHandleForHeapStart();gpu.ptr+=UINT64(base)*d->resource_stride;
    d->cmd->SetComputeRootSignature(k->root.Get());d->cmd->SetComputeRootDescriptorTable(0,gpu);d->cmd->SetPipelineState(k->state.Get());d->cmd->Dispatch(groups,1,1);
    for(uint32_t i=0;i<count;++i)if(k->binding[i].access&RHI_STORAGE_WRITE){
        // Restore the existing ordinary graphics/index/update state. This
        // transition orders UAV writes before subsequent reads or updates.
        transition(d,slots[i]->data.Get(),D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_GENERIC_READ);
        slots[i]->compact_owner=0;slots[i]->compact_epoch=0;
    }
    return RHI_OK;
}
static rhi_result_t resident_destroy(void*state,rhi_pipeline_t h){
    auto*d=static_cast<Device*>(state);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;if(d->recording)return RHI_ERROR_INVALID_STATE;
    auto*k=find_resident(d,h);if(!k)return RHI_ERROR_INVALID_HANDLE;defer(d,*k);return RHI_OK;
}
static const rhi_resident_compute_backend_t resident_ops={RHI_RESIDENT_COMPUTE_TABLE_VERSION,resident_limits,resident_storage,resident_pipeline,resident_dispatch,resident_destroy};
