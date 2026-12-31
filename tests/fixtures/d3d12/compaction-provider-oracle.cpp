/* Test-only native D3D12 provider observer. Macro probes retain the real
 * native void calls and record their exact arguments/counts after each call.
 * A separate actual queue gate exercises accepted-frame quarantine. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_6.h>
#if __has_include(<dxcore_interface.h>)
#include <dxcore_interface.h>
#endif
#include <wrl/client.h>
static HANDLE fail_event=nullptr;
static unsigned wait_calls,intercepted,dispatch_calls,draw_calls,indirect_calls,execute_calls,heap_calls;
static unsigned map_calls,allocation_calls,view_count,last_descriptor_plan;
static bool capture_views,view_write[8];
static SIZE_T view_addresses[8];
static UINT compact_test_map(UINT n){++map_calls;return n;}
template<class T> static T compact_test_allocation(T p){++allocation_calls;return p;}
static void compact_test_view(D3D12_CPU_DESCRIPTOR_HANDLE h,bool write){
    if(capture_views){if(view_count<8){view_addresses[view_count]=h.ptr;view_write[view_count]=write;}++view_count;}
}
static UINT indirect_count;static UINT64 indirect_offset,indirect_count_offset;
static ID3D12Resource *indirect_args,*indirect_count_buffer;
static ID3D12CommandSignature *indirect_signature;
static DWORD WINAPI compact_test_wait(HANDLE event,DWORD ms){++wait_calls;if(fail_event&&event==fail_event){++intercepted;return WAIT_TIMEOUT;}return WaitForSingleObject(event,ms);}
static void compact_test_indirect(ID3D12CommandSignature*s,UINT count,ID3D12Resource*args,UINT64 offset,ID3D12Resource*countbuf,UINT64 countoff){
    ++indirect_calls;indirect_signature=s;indirect_count=count;indirect_args=args;indirect_offset=offset;
    indirect_count_buffer=countbuf;indirect_count_offset=countoff;
}
#define Map(sub,...) Map(compact_test_map(sub),__VA_ARGS__)
#define CreateCommittedResource(hp,...) CreateCommittedResource(compact_test_allocation(hp),__VA_ARGS__)
#define CreateDescriptorHeap(desc,...) CreateDescriptorHeap(compact_test_allocation(desc),__VA_ARGS__)
#define CreateShaderResourceView(r,desc,dest) CreateShaderResourceView(r,desc,dest), compact_test_view(dest,false)
#define CreateUnorderedAccessView(r,c,desc,dest) CreateUnorderedAccessView(r,c,desc,dest), compact_test_view(dest,true)
#define WaitForSingleObject compact_test_wait
#define Dispatch(...) Dispatch(__VA_ARGS__), ++dispatch_calls
#define DrawIndexedInstanced(...) DrawIndexedInstanced(__VA_ARGS__), ++draw_calls
#define ExecuteIndirect(sig,count,args,off,countbuf,countoff) ExecuteIndirect(sig,count,args,off,countbuf,countoff), compact_test_indirect(sig,count,args,off,countbuf,countoff)
#define ExecuteCommandLists(...) ExecuteCommandLists(__VA_ARGS__), ++execute_calls
#define SetDescriptorHeaps(...) SetDescriptorHeaps(__VA_ARGS__), ++heap_calls
#include "rhi_d3d12.cpp"
#undef Map
#undef CreateCommittedResource
#undef CreateDescriptorHeap
#undef CreateShaderResourceView
#undef CreateUnorderedAccessView
#undef WaitForSingleObject
#undef Dispatch
#undef DrawIndexedInstanced
#undef ExecuteIndirect
#undef ExecuteCommandLists
#undef SetDescriptorHeaps
#define CHECK(x) do{if(!(x)){std::fprintf(stderr,"compaction provider line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static Device*dev(rhi_t*r){return const_cast<Device*>(static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend())));}
struct Snapshot {
    Device*d=nullptr;ID3D12DescriptorHeap*heap=nullptr;ID3D12GraphicsCommandList*cmd=nullptr;ID3D12CommandAllocator*allocator=nullptr;
    ID3D12Resource*upload=nullptr,*transfer0=nullptr,*transfer1=nullptr;size_t used=0,staging=0;
    uint64_t accepted=0,attempted=0,fence=0;
    unsigned current=0,waits=0,pending=0,executes=0,heaps=0,dispatches=0,resident_cursor=0,maps=0,allocs=0;
};
static Snapshot trace;
extern "C" int hue_test_compact_snapshot(rhi_t*r,int expected_dispatches){
    auto*d=dev(r);CHECK(d&&d->recording&&compact_heap_base==buffers+textures+resident_descriptors);
    CHECK(d->resource_heap->GetDesc().NumDescriptors==compact_heap_base+compact_descriptors&&compact_descriptors==128);
    auto&f=d->frame[d->current];Snapshot now{d,d->resource_heap.Get(),d->cmd.Get(),f.allocator.Get(),
        f.updates.resource.Get(),f.transfer[0].Get(),f.transfer[1].Get(),f.updates.used,f.staging.size(),
        d->graphics.accepted,d->graphics.attempted,f.fence,d->current,wait_calls,d->pending_count,execute_calls,heap_calls,dispatch_calls,d->resident_cursor,map_calls,allocation_calls};
    if(expected_dispatches<0){
        ComPtr<ID3D12InfoQueue> info;CHECK(SUCCEEDED(d->device.As(&info))&&info);
        trace=now;view_count=0;capture_views=true;return 0;
    }
    CHECK(now.d==trace.d&&now.heap==trace.heap&&now.cmd==trace.cmd&&now.allocator==trace.allocator&&now.upload==trace.upload&&
        now.transfer0==trace.transfer0&&now.transfer1==trace.transfer1&&now.used==trace.used&&now.staging==trace.staging&&now.accepted==trace.accepted&&
        now.attempted==trace.attempted&&now.fence==trace.fence&&now.current==trace.current&&now.waits==trace.waits&&now.pending==trace.pending&&
        now.executes==trace.executes&&now.heaps==trace.heaps&&now.resident_cursor==trace.resident_cursor&&
        now.dispatches==trace.dispatches+static_cast<unsigned>(expected_dispatches)&&now.maps==trace.maps&&now.allocs==trace.allocs);
    CHECK(view_count==(expected_dispatches==0?0u:expected_dispatches==1?3u:8u));
    if(expected_dispatches){
        auto base=d->resource_heap->GetCPUDescriptorHandleForHeapStart().ptr;
        CHECK(view_addresses[0]>=base&&((view_addresses[0]-base)%d->resource_stride)==0);
        const auto start=(view_addresses[0]-base)/d->resource_stride;
        CHECK(start>=compact_heap_base&&start+view_count<=compact_heap_base+compact_descriptors);
        const auto relative=start-compact_heap_base;
        CHECK((relative/compact_stage_descriptors)%frames==d->current);
        CHECK(relative%compact_stage_descriptors==(expected_dispatches==1?2u:0u));
        last_descriptor_plan=static_cast<unsigned>(relative/(frames*compact_stage_descriptors));
        static constexpr bool roles[8]={false,true,false,true,true,false,false,true};
        UINT stage_start=expected_dispatches==1?2u:0u;
        for(UINT i=0;i<view_count;++i)CHECK(view_addresses[i]==view_addresses[0]+i*d->resource_stride&&view_write[i]==roles[i+stage_start]);
        capture_views=false;
    }
    return 0;
}
extern "C" unsigned hue_test_compact_indirect_count(){return indirect_calls;}
extern "C" unsigned hue_test_compact_ordinary_count(){return draw_calls;}
extern "C" int hue_test_compact_exact_indirect(rhi_t*r,rhi_pipeline_t h){
    auto*d=dev(r);auto*p=find_compact(d,h);CHECK(p&&d->recording);
    CHECK(last_descriptor_plan==(h&RHI_HANDLE_SLOT_MASK)-compact_slot_base&&indirect_signature==p->signature.Get()&&indirect_count==1&&indirect_args==p->flight[d->current].args.Get()&&
        !indirect_offset&&!indirect_count_buffer&&!indirect_count_offset);
    return 0;
}
extern "C" int hue_test_compact_collect(rhi_t*r){auto*d=dev(r);CHECK(d&&!d->recording&&idle(d)==RHI_OK);collect(d,d->graphics.accepted);return 0;}
static void count_log(void*user,const char*message){unsigned*count=static_cast<unsigned*>(user);++*count;std::fprintf(stderr,"%s\n",message);}
extern "C" int hue_test_compact_terminal(){
    unsigned logs=0;
    rhi_device_desc_t desc{};desc.backend=rhi_d3d12_backend();desc.enable_validation=1;desc.log=count_log;desc.log_user=&logs;
    rhi_t*r=nullptr;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    auto*d=dev(r);auto*old=device_quarantine_list.load(std::memory_order_acquire);
    const uint32_t triangle[]={0,1,2};const rhi_buffer_desc_t bd{sizeof triangle,triangle};
    rhi_buffer_t mesh=0,mask=0,ids=0;CHECK(rhi_create_buffer(r,&bd,&mesh)==RHI_OK);
    rhi_storage_desc_t sd{4,nullptr,RHI_STORAGE_READ};CHECK(rhi_create_resident_storage(r,&sd,&mask)==RHI_OK);
    sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;CHECK(rhi_create_resident_storage(r,&sd,&ids)==RHI_OK);
    rhi_pipeline_t plan=0;CHECK(rhi_prepare_compacted_draw(r,mesh,3,0,0,1,&plan)==RHI_OK);
    auto*p=find_compact(d,plan);CHECK(p);
    ComPtr<ID3D12Fence> gate;CHECK(SUCCEEDED(d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&gate)))&&SUCCEEDED(d->queue->Wait(gate.Get(),1)));
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_compact_indices(r,plan,mask,ids,0)==RHI_OK);
    const unsigned frame=d->current;
    auto*args=p->flight[frame].args.Get();auto*counts=p->flight[frame].counts.Get();auto*offsets=p->flight[frame].offsets.Get();auto*sig=p->signature.Get();
    CHECK(args&&counts&&offsets&&sig&&rhi_end_frame(r)==RHI_OK);
    const UINT64 accepted=d->graphics.accepted;CHECK(accepted&&d->frame[frame].fence==accepted&&d->fence->GetCompletedValue()<accepted);
    CHECK(rhi_destroy_compacted_draw(r,plan)==RHI_OK&&rhi_destroy_compacted_draw(r,plan)==RHI_ERROR_INVALID_HANDLE);
    CHECK(!p->live&&p->signature.Get()==sig&&p->flight[frame].args.Get()==args&&d->pending_count);
    fail_event=d->event;intercepted=0;rhi_shutdown(r);
    CHECK(intercepted==1&&device_quarantine_list.load(std::memory_order_acquire)==d&&d->quarantine_next==old);
    CHECK(!d->log&&!d->user&&p->signature.Get()==sig&&p->flight[frame].args.Get()==args&&p->flight[frame].counts.Get()==counts&&p->flight[frame].offsets.Get()==offsets);
    fail_event=nullptr;CHECK(SUCCEEDED(gate->Signal(1)));GraphicsQueueOps ops{d};CHECK(ops.wait(accepted)==hue_frame::Completion::complete);
    ComPtr<ID3D12InfoQueue> info;CHECK(SUCCEEDED(d->device.As(&info))&&info);{
        for(UINT64 i=0;i<info->GetNumStoredMessages();++i){SIZE_T size=0;if(FAILED(info->GetMessage(i,nullptr,&size))||!size)continue;
            std::vector<char> buf(size);auto*m=reinterpret_cast<D3D12_MESSAGE*>(buf.data());
            CHECK(SUCCEEDED(info->GetMessage(i,m,&size))&&m->Severity>D3D12_MESSAGE_SEVERITY_ERROR);}
    }
    unsigned before=logs;device_quarantine_list.store(old,std::memory_order_release);cleanup(d);CHECK(logs==before);
    std::puts("PASS D3D12 native debug info queue available and checked, no validation errors");
    std::puts("PASS D3D12 accepted compaction frame retirement and unknown completion keep private signature/counts/offsets/args; actual fence cleanup");
    return 0;
}
