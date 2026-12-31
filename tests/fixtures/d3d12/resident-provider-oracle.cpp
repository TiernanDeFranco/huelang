/* Test-only native provider observer. One actual accepted upload is held by a
 * real queue gate; only the targeted Win32 event wait returns WAIT_TIMEOUT. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
static HANDLE fail_event=nullptr;
static unsigned wait_calls=0,intercepted=0;
static DWORD WINAPI resident_test_wait(HANDLE event,DWORD ms){
    ++wait_calls;if(fail_event&&event==fail_event){++intercepted;return WAIT_TIMEOUT;}
    return WaitForSingleObject(event,ms);
}
#define WaitForSingleObject resident_test_wait
#include "rhi_d3d12.cpp"
#undef WaitForSingleObject
#define CHECK(x) do{if(!(x)){std::fprintf(stderr,"resident provider line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static Device*dev(rhi_t*r){return const_cast<Device*>(static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend())));}
struct Snapshot {
    Device*d=nullptr;ID3D12DescriptorHeap*heap=nullptr;ID3D12GraphicsCommandList*cmd=nullptr;ID3D12CommandAllocator*allocator=nullptr;
    ID3D12Resource*upload=nullptr,*transfer0=nullptr,*transfer1=nullptr;size_t used=0,staging=0;uint64_t accepted=0,attempted=0,fence=0;unsigned current=0,waits=0,pending=0;
};
static Snapshot trace;
extern "C" int hue_test_resident_snapshot(rhi_t*r,int compare){
    auto*d=dev(r);CHECK(d&&d->recording&&compact_heap_base==buffers+textures+resident_descriptors&&compact_descriptors==128&&d->resource_heap->GetDesc().NumDescriptors==compact_heap_base+compact_descriptors);auto&f=d->frame[d->current];
    Snapshot now{d,d->resource_heap.Get(),d->cmd.Get(),f.allocator.Get(),f.updates.resource.Get(),f.transfer[0].Get(),f.transfer[1].Get(),f.updates.used,f.staging.size(),d->graphics.accepted,d->graphics.attempted,f.fence,d->current,wait_calls,d->pending_count};
    if(!compare){
        if(!d->resident_cursor){ComPtr<ID3D12InfoQueue> info;if(SUCCEEDED(d->device.As(&info)))std::puts("D3D12 resident test: native debug info queue available");else std::puts("D3D12 resident test: native debug info queue unavailable");}
        trace=now;return 0;
    }
    CHECK(now.d==trace.d&&now.heap==trace.heap&&now.cmd==trace.cmd&&now.allocator==trace.allocator&&now.upload==trace.upload&&now.transfer0==trace.transfer0&&now.transfer1==trace.transfer1&&now.used==trace.used&&now.staging==trace.staging&&now.accepted==trace.accepted&&now.attempted==trace.attempted&&now.fence==trace.fence&&now.current==trace.current&&now.waits==trace.waits&&now.pending==trace.pending);
    return 0;
}
extern "C" unsigned hue_test_resident_cursor(rhi_t*r){return dev(r)->resident_cursor;}
extern "C" int hue_test_resident_pass_guard(rhi_t*r,rhi_pipeline_t h,const rhi_buffer_t*b,uint32_t n,uint32_t groups){return resident_dispatch(dev(r),h,b,n,groups);}
extern "C" int hue_test_resident_collect(rhi_t*r){auto*d=dev(r);CHECK(d&&!d->recording&&idle(d)==RHI_OK);collect(d,d->graphics.accepted);return 0;}
extern "C" int hue_test_resident_slot_restore(rhi_t*r,rhi_buffer_t h){auto*d=dev(r);auto*b=find(d->buffer_slot,buffer_kind,h);CHECK(b&&b->generation==1&&!b->access&&!b->ordinary_generation);return 0;}
static void count_log(void*user,const char*message){unsigned*count=static_cast<unsigned*>(user);++*count;std::fprintf(stderr,"%s\n",message);}
extern "C" int hue_test_resident_creation_failure(){
    unsigned logs=0;rhi_device_desc_t desc{};desc.backend=rhi_d3d12_backend();desc.enable_validation=1;desc.log=count_log;desc.log_user=&logs;rhi_t*r=nullptr;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    auto*d=dev(r);CHECK(d&&!d->recording&&!d->graphics.accepted);auto*old=device_quarantine_list.load(std::memory_order_acquire);
    ComPtr<ID3D12Fence> gate;CHECK(SUCCEEDED(d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&gate)))&&SUCCEEDED(d->queue->Wait(gate.Get(),1)));
    const unsigned frame=d->current;uint32_t payload[]={1,2,3,4};rhi_storage_desc_t sd{sizeof payload,payload,RHI_STORAGE_READ};rhi_buffer_t h=99;
    fail_event=d->event;intercepted=0;const auto status=rhi_create_resident_storage(r,&sd,&h);
    CHECK(status==RHI_ERROR_BACKEND&&!h&&d->failed&&intercepted==1&&d->graphics.accepted==1&&!d->graphics.unfenced&&d->frame[frame].fence==1&&d->fence->GetCompletedValue()<1);
    auto*staging=d->frame[frame].transfer[0].Get();auto*destination=d->frame[frame].transfer[1].Get();CHECK(staging&&destination&&!d->buffer_slot[0].data&&rhi_begin_frame(r)==RHI_ERROR_BACKEND);
    CHECK(rhi_create_resident_storage(r,&sd,&h)==RHI_ERROR_BACKEND&&!h);
    rhi_shutdown(r);CHECK(intercepted==2&&device_quarantine_list.load(std::memory_order_acquire)==d&&d->quarantine_next==old);
    CHECK(d->frame[frame].transfer[0].Get()==staging&&d->frame[frame].transfer[1].Get()==destination&&!d->log&&!d->user);
    // Test-only real completion and reclamation. Production never reopens or
    // reuses the terminal device or accepts the interrupted upload's handle.
    fail_event=nullptr;CHECK(SUCCEEDED(gate->Signal(1)));GraphicsQueueOps ops{d};CHECK(ops.wait(1)==hue_frame::Completion::complete);
    ComPtr<ID3D12InfoQueue> info;if(SUCCEEDED(d->device.As(&info))){for(UINT64 n=0;n<info->GetNumStoredMessages();++n){SIZE_T size=0;if(FAILED(info->GetMessage(n,nullptr,&size))||!size)continue;std::vector<char> buf(size);auto*msg=reinterpret_cast<D3D12_MESSAGE*>(buf.data());CHECK(SUCCEEDED(info->GetMessage(n,msg,&size))&&msg->Severity>D3D12_MESSAGE_SEVERITY_ERROR);}}
    const unsigned before=logs;device_quarantine_list.store(old,std::memory_order_release);cleanup(d);CHECK(logs==before);
    std::puts("PASS D3D12 real accepted creation transfer timeout retains both objects; quarantine detaches caller; actual completion cleanup");return 0;
}
