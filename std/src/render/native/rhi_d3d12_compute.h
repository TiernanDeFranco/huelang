/* Included in the D3D12 provider's private implementation namespace. The
 * fixed u32 map never exposes writable render resources or the graphics
 * descriptor heap. Every GPU resource is prepared before dispatch. */
static rhi_result_t init_compute_commands(Device*d){
    auto&c=d->compute;
    if(c.event)return RHI_OK;
    auto bad=[&](HRESULT h,const char*op){c.reset();return error(d,h,op);};
    HRESULT h=d->device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,IID_PPV_ARGS(&c.allocator));
    if(FAILED(h))return bad(h,"compute allocator");
    h=d->device->CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,c.allocator.Get(),nullptr,IID_PPV_ARGS(&c.list));
    if(FAILED(h))return bad(h,"compute list");
    if(FAILED(h=c.list->Close()))return bad(h,"compute list close");
    h=d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&c.fence));
    if(FAILED(h))return bad(h,"compute fence");
    c.event=CreateEventW(nullptr,FALSE,FALSE,nullptr);
    if(!c.event){c.reset();return RHI_ERROR_BACKEND;}
    return RHI_OK;
}
static uint32_t next_compute_generation(){
    uint32_t prior=compute_generation.load(std::memory_order_relaxed);
    while(prior<generation_max){
        if(compute_generation.compare_exchange_weak(prior,prior+1,std::memory_order_relaxed))return prior+1;
    }
    return 0; // never recycle a stale generation across devices or slots
}
static ComputeKernel*find_compute(Device*d,uint32_t h){
    unsigned i=(h&RHI_HANDLE_SLOT_MASK);
    if(!h||((h>>kind_shift)&3)!=pipeline_kind||i<pipelines||i>=pipelines+compute_kernels)return nullptr;
    auto&k=d->kernels[i-pipelines];
    return k.live&&k.generation==(h>>generation_shift)?&k:nullptr;
}
static rhi_result_t compute_create(void*state,const uint32_t*words,size_t bytes,
                                  uint32_t width,uint32_t capacity,uint32_t*out){
    auto*d=static_cast<Device*>(state);*out=0;
    if(d->recording)return RHI_ERROR_INVALID_STATE;
    if(d->failed||d->compute.completion.submitted)return RHI_ERROR_BACKEND;
    if(compute_quarantined.load(std::memory_order_acquire))return RHI_ERROR_UNSUPPORTED;
    hue_d3d12_compute_packet_t artifact{};
    if(!hue_d3d12_compute_packet(words,bytes,width,&artifact))return RHI_ERROR_INVALID_ARGUMENT;
    if(!capacity||capacity>compute_elements||1u+(capacity-1u)/width>compute_groups)return RHI_ERROR_UNSUPPORTED;
    unsigned index=0;
    for(;index<compute_kernels&&d->kernels[index].live;++index){}
    if(index==compute_kernels)return RHI_ERROR_LIMIT;
    if(compute_generation.load(std::memory_order_relaxed)>=generation_max)return RHI_ERROR_LIMIT;
    auto rc=init_compute_commands(d);if(rc)return rc;
    auto&k=d->kernels[index];
    const size_t size=(size_t)capacity*4;
    auto bad=[&](rhi_result_t value){k.reset();return value;};
    if((rc=new_buffer(d,size,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ,k.input)))return bad(rc);
    if((rc=new_buffer(d,size,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST,k.readback)))return bad(rc);
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);auto desc=buffer(size);
    desc.Flags=D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    HRESULT h=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&desc,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,nullptr,IID_PPV_ARGS(&k.output));
    if(FAILED(h))return bad(error(d,h,"compute UAV buffer"));
    D3D12_RANGE empty{0,0},read{0,size};
    void *mapped=nullptr;
    if(FAILED(h=k.input->Map(0,&empty,&mapped)))return bad(error(d,h,"compute input map"));
    if(!mapped){k.input->Unmap(0,&empty);return bad(RHI_ERROR_BACKEND);}
    k.input_map=mapped;mapped=nullptr;
    if(FAILED(h=k.readback->Map(0,&read,&mapped)))return bad(error(d,h,"compute readback map"));
    if(!mapped){k.readback->Unmap(0,&empty);return bad(RHI_ERROR_BACKEND);}
    k.readback_map=mapped;
    D3D12_DESCRIPTOR_HEAP_DESC hd{};hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    hd.NumDescriptors=2;hd.Flags=D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    if(FAILED(h=d->device->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&k.descriptors))))
        return bad(error(d,h,"compute descriptors"));
    D3D12_SHADER_RESOURCE_VIEW_DESC sv{};sv.Format=DXGI_FORMAT_R32_TYPELESS;
    sv.ViewDimension=D3D12_SRV_DIMENSION_BUFFER;sv.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    sv.Buffer.NumElements=capacity;sv.Buffer.Flags=D3D12_BUFFER_SRV_FLAG_RAW;
    d->device->CreateShaderResourceView(k.input.Get(),&sv,cpu(k.descriptors.Get(),0,d->resource_stride));
    D3D12_UNORDERED_ACCESS_VIEW_DESC uv{};uv.Format=DXGI_FORMAT_R32_TYPELESS;
    uv.ViewDimension=D3D12_UAV_DIMENSION_BUFFER;uv.Buffer.NumElements=capacity;uv.Buffer.Flags=D3D12_BUFFER_UAV_FLAG_RAW;
    d->device->CreateUnorderedAccessView(k.output.Get(),nullptr,&uv,cpu(k.descriptors.Get(),1,d->resource_stride));
    D3D12_DESCRIPTOR_RANGE ranges[2]{};
    ranges[0].RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_SRV;ranges[0].NumDescriptors=1;
    ranges[1].RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_UAV;ranges[1].NumDescriptors=1;
    ranges[1].OffsetInDescriptorsFromTableStart=1;
    D3D12_ROOT_PARAMETER params[2]{};
    params[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;params[0].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    params[0].DescriptorTable={2,ranges};
    params[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;params[1].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    params[1].Constants={0,0,1};
    D3D12_ROOT_SIGNATURE_DESC root{};root.NumParameters=2;root.pParameters=params;
    ComPtr<ID3DBlob> serialized,messages;
    if(FAILED(h=D3D12SerializeRootSignature(&root,D3D_ROOT_SIGNATURE_VERSION_1,&serialized,&messages)))
        return bad(error(d,h,"compute root signature serialization"));
    if(FAILED(h=d->device->CreateRootSignature(0,serialized->GetBufferPointer(),serialized->GetBufferSize(),IID_PPV_ARGS(&k.root))))
        return bad(error(d,h,"compute root signature"));
    D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};ps.pRootSignature=k.root.Get();ps.CS={artifact.code,artifact.size};
    if(FAILED(h=d->device->CreateComputePipelineState(&ps,IID_PPV_ARGS(&k.pipeline))))
        return bad(error(d,h,"compute pipeline"));
    const uint32_t generation=next_compute_generation();
    if(!generation)return bad(RHI_ERROR_LIMIT);
    k.width=width;k.capacity=capacity;k.generation=generation;k.live=true;
    *out=handle(pipeline_kind,pipelines+index,generation);return RHI_OK;
}
static rhi_result_t compute_run(void*state,uint32_t h,const uint32_t*in,uint32_t*out,uint32_t count){
    auto*d=static_cast<Device*>(state);
    if(d->recording)return RHI_ERROR_INVALID_STATE;
    auto*k=find_compute(d,h);
    if(!k)return RHI_ERROR_INVALID_HANDLE;
    auto&c=d->compute;
    if(d->failed||c.completion.submitted||compute_quarantined.load(std::memory_order_acquire))return RHI_ERROR_BACKEND;
    if(count>k->capacity)return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    if(!c.completion.can_submit())return RHI_ERROR_LIMIT;
    const size_t size=(size_t)count*4;
    memcpy(k->input_map,in,size);
    HRESULT hr=c.allocator->Reset();
    if(SUCCEEDED(hr))hr=c.list->Reset(c.allocator.Get(),k->pipeline.Get());
    if(FAILED(hr)){d->failed=true;return error(d,hr,"compute command reset");}
    ID3D12DescriptorHeap*heaps[]={k->descriptors.Get()};c.list->SetDescriptorHeaps(1,heaps);
    c.list->SetComputeRootSignature(k->root.Get());
    c.list->SetComputeRootDescriptorTable(0,k->descriptors->GetGPUDescriptorHandleForHeapStart());
    c.list->SetComputeRoot32BitConstant(1,count,0);
    c.list->Dispatch(1u+(count-1u)/k->width,1,1);
    // UAV->COPY_SOURCE transition orders shader writes before exact readback.
    // Return to UAV for the next dispatch; no graphics resource is involved.
    D3D12_RESOURCE_BARRIER barrier{};barrier.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition={k->output.Get(),D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE};
    c.list->ResourceBarrier(1,&barrier);
    c.list->CopyBufferRegion(k->readback.Get(),0,k->output.Get(),0,size);
    std::swap(barrier.Transition.StateBefore,barrier.Transition.StateAfter);
    c.list->ResourceBarrier(1,&barrier);
    if(FAILED(hr=c.list->Close())){d->failed=true;return error(d,hr,"compute command close");}
    ComputeQueueOps ops{d};
    const auto submitted=hue_compute::submit(c.completion,ops);
    if(submitted!=hue_compute::Submission::complete){
        d->failed=true;
        if(d->log)d->log(d->user,"D3D12 compute submission failed; output not published");
        return submitted==hue_compute::Submission::limit?RHI_ERROR_LIMIT:RHI_ERROR_BACKEND;
    }
    memcpy(out,k->readback_map,size);return RHI_OK;
}
static rhi_result_t compute_destroy(void*state,uint32_t h){
    auto*d=static_cast<Device*>(state);
    if(d->recording)return RHI_ERROR_INVALID_STATE;
    auto*k=find_compute(d,h);
    if(!k)return RHI_ERROR_INVALID_HANDLE;
    if(d->compute.completion.submitted)return RHI_ERROR_INVALID_STATE;
    k->reset();return RHI_OK;
}
