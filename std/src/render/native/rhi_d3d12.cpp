/* Native D3D12 RHI candidate. The initial gate is offscreen sampled targets,
 * compile-time DXIL pipelines, descriptor-table bindless and fence-protected
 * command recording/readback. No unsupported capability is advertised. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_6.h>
#if __has_include(<dxcore_interface.h>)
#include <dxcore_interface.h>
#define HUE_DXCORE_IDENTITY 1
#endif
#include <wrl/client.h>
#include <array>
#include <new>
#include <cstring>
#include <cstdio>
#include <algorithm>
#include <vector>
#include <atomic>
#include "rhi_d3d12_compute_fence.h"
#include "rhi_d3d12_frame_fence.h"
#include "rhi_d3d12_compute_packet.h"
extern "C" {
#include "rhi.h"
#include "rhi_targets.h"
#include "rhi_texture_chain.h"
#include "rhi_d3d12_resident_packet.h"
}
using Microsoft::WRL::ComPtr;
namespace {
constexpr UINT frames=2, swap_images=2, persistent_buffers=3072, transient_buffers=512, buffers=persistent_buffers+frames*transient_buffers, textures=4096, samplers=2048, targets=128, pipelines=256;
static_assert(buffers<=RHI_HANDLE_SLOT_MASK+1 && textures<=RHI_HANDLE_SLOT_MASK+1 && samplers<=D3D12_MAX_SHADER_VISIBLE_SAMPLER_HEAP_SIZE);
constexpr UINT compute_kernels=16,compute_groups=65535,compute_width=256,compute_elements=16u*1024u*1024u;
static_assert(pipelines+compute_kernels<=RHI_HANDLE_SLOT_MASK+1);
static std::atomic<uint32_t> compute_generation{0};
static std::atomic<bool> compute_quarantined{false};
constexpr UINT kind_shift=12, generation_shift=14, generation_max=UINT32_MAX>>generation_shift;
constexpr UINT buffer_kind=RHI_RESOURCE_BUFFER,texture_kind=RHI_RESOURCE_TEXTURE,sampler_kind=RHI_RESOURCE_SAMPLER,pipeline_kind=RHI_RESOURCE_PIPELINE;
constexpr UINT resident_pipelines=16,resident_dispatches=64;
constexpr UINT resident_generation_base=0x30000u,resident_generations=0x10000u,ordinary_buffer_generation_max=0x1ffffu;
constexpr UINT resident_descriptors=frames*resident_dispatches*RHI_RESIDENT_MAX_BINDINGS;
constexpr UINT compact_plans=8,compact_tile=256,compact_stage_descriptors=8;
constexpr UINT compact_slot_base=pipelines+compute_kernels+resident_pipelines;
constexpr UINT compact_heap_base=buffers+textures+resident_descriptors;
constexpr UINT compact_descriptors=compact_plans*frames*compact_stage_descriptors;
static std::atomic<uint32_t> compact_plan_ids[compact_plans]{};
static_assert(compact_slot_base+compact_plans<=RHI_HANDLE_SLOT_MASK+1 && compact_heap_base+compact_descriptors<=D3D12_MAX_SHADER_VISIBLE_DESCRIPTOR_HEAP_SIZE_TIER_1);
static std::atomic<uint32_t> resident_buffer_ids[persistent_buffers]{},resident_pipeline_ids[resident_pipelines]{};
constexpr DXGI_FORMAT depth_format=DXGI_FORMAT_D32_FLOAT,swap_format=DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,swap_resource_format=DXGI_FORMAT_R8G8B8A8_UNORM;
enum { target_kind=0 };
struct Buffer {uint32_t generation=1;bool live=false,transient=false;size_t size=0,offset=0;ComPtr<ID3D12Resource> data;uint32_t access=0,ordinary_generation=0; rhi_pipeline_t compact_owner=0; uint64_t compact_epoch=0;};
struct Texture { uint32_t generation=1; bool live=false,depth=false; unsigned owner=UINT_MAX; ComPtr<ID3D12Resource> image; };
struct Sampler {uint32_t generation=1;bool live=false;};
struct Target {uint32_t generation=1;bool live=false,sampled=false,color_written=false,depth_written=false; unsigned slot=0,depth_slot=UINT_MAX;UINT width=0,height=0;DXGI_FORMAT format=DXGI_FORMAT_UNKNOWN;D3D12_RESOURCE_STATES color_state=D3D12_RESOURCE_STATE_RENDER_TARGET,depth_state=D3D12_RESOURCE_STATE_DEPTH_WRITE;ComPtr<ID3D12Resource> color,depth;};
struct Pipeline {uint32_t generation=1;bool live=false,depth_only=false;UINT push_size=0,constant_root=UINT_MAX,buffer_root=0,texture_root=0,sampler_root=0;DXGI_FORMAT format=DXGI_FORMAT_UNKNOWN;std::array<rhi_auto_bind_t,RHI_MAX_AUTO_BIND> bindings{};UINT binding_count=0;ComPtr<ID3D12RootSignature> root;ComPtr<ID3D12PipelineState> state;};
// A frame slot owns its CPU-visible upload memory until its fence completes.
struct UpdatePage {
    static constexpr size_t limit = 4 * 1024 * 1024;
    size_t capacity = 64 * 1024;
    ComPtr<ID3D12Resource> resource;
    unsigned char *mapped = nullptr;
    size_t used = 0;
    ~UpdatePage() { if (mapped) resource->Unmap(0, nullptr); }
};
struct Frame {UpdatePage updates;ComPtr<ID3D12CommandAllocator> allocator;UINT64 fence=0;std::vector<ComPtr<ID3D12Resource>> staging;std::array<ComPtr<ID3D12Resource>,2> transfer;bool timed=false;};
struct SwapImage {ComPtr<ID3D12Resource> color,depth;UINT64 fence=0;};
struct PendingRelease {
    UINT64 fence;
    void *slot;
    void (*release)(void *);
};
struct ComputeKernel {
    bool live=false;
    uint32_t width=0,capacity=0,generation=0;
    ComPtr<ID3D12Resource> input,output,readback;
    ComPtr<ID3D12DescriptorHeap> descriptors;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pipeline;
    void *input_map=nullptr,*readback_map=nullptr;
    void reset(){
        if(input_map){input->Unmap(0,nullptr);input_map=nullptr;}
        if(readback_map){D3D12_RANGE empty{0,0};readback->Unmap(0,&empty);readback_map=nullptr;}
        pipeline.Reset();root.Reset();descriptors.Reset();
        input.Reset();output.Reset();readback.Reset();
        width=capacity=generation=0;live=false;
    }
    ~ComputeKernel(){reset();}
};
struct ComputeCommands {
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    HANDLE event=nullptr;
    hue_compute::FenceState completion;
    void reset(){
        if(event){CloseHandle(event);event=nullptr;}
        list.Reset();allocator.Reset();fence.Reset();
    }
    ~ComputeCommands(){reset();}
};
struct ResidentPipeline {
    uint32_t generation=0,binding_count=0,groups=0;bool live=false;
    std::array<rhi_resident_binding_t,RHI_RESIDENT_MAX_BINDINGS> binding{};
    ComPtr<ID3D12RootSignature> root;ComPtr<ID3D12PipelineState> state;
};
struct CompactStage {ComPtr<ID3D12RootSignature> root;ComPtr<ID3D12PipelineState> state;};
struct CompactFlight {ComPtr<ID3D12Resource> counts,offsets,args;};
struct CompactPlan {
    uint32_t generation=0,capacity=0,index_count=0,first_index=0;
    int32_t base_vertex=0;bool live=false;
    rhi_buffer_t indices=0,visible=0;uint64_t compact_epoch=0,draw_epoch=0;
    ComPtr<ID3D12CommandSignature> signature;
    std::array<CompactStage,3> stages;
    std::array<CompactFlight,frames> flight;
};
struct Device {
    // Each persistent slot can appear at most once. Never recycle a descriptor
    // while a submitted command list may still reference its heap index.
    std::array<PendingRelease,persistent_buffers+textures+samplers+targets+pipelines+resident_pipelines+compact_plans> pending;
    unsigned pending_count=0, pending_head=0;
    UINT64 pending_fence=0;
    rhi_log_fn log=nullptr;void*user=nullptr;ComPtr<IDXGIFactory6> factory;ComPtr<IDXGIAdapter1> adapter;ComPtr<ID3D12Device> device;ComPtr<ID3D12CommandQueue> queue;ComPtr<ID3D12GraphicsCommandList> cmd;ComPtr<ID3D12Fence> fence;HANDLE event=nullptr;hue_frame::FenceState graphics;
    HWND hwnd=nullptr;ComPtr<IDXGISwapChain3> swap;std::array<SwapImage,swap_images> swap_image{};UINT swap_width=0,swap_height=0,swap_index=0;bool swap_active=false,swap_used=false,tearing=false,swap_ready=false;
    ComPtr<ID3D12QueryHeap> timestamp_heap;ComPtr<ID3D12Resource> timestamp_readback;UINT64 timestamp_hz=0,gpu_ns=0;bool record_timing=false;std::array<Frame,frames> frame{};UINT current=0;bool recording=false,failed=false;uint32_t target_caps=0;Target*active_target=nullptr;bool active_color=false,active_depth=false;Pipeline*active_pipeline=nullptr;bool pushed=false;std::array<UINT,RHI_MAX_PUSH_CONSTANTS/4> push{};ComPtr<ID3D12DescriptorHeap> resource_heap,sampler_heap,rtv_heap,dsv_heap;UINT resource_stride=0,sampler_stride=0,rtv_stride=0,dsv_stride=0;std::array<Buffer,buffers> buffer_slot{};std::array<Texture,textures> texture{};std::array<Sampler,samplers> sampler{};std::array<Target,targets> target{};std::array<Pipeline,pipelines> pipeline{};
    std::array<ComputeKernel,compute_kernels> kernels;
    std::array<ResidentPipeline,resident_pipelines> resident;
    UINT resident_cursor=0;
    std::array<CompactPlan,compact_plans> compact;
    uint64_t compact_epoch=0;bool compact_epoch_exhausted=false;
    ComputeCommands compute;
    Device *quarantine_next=nullptr;
};
// If a still-live queue cannot establish completion, intentionally retain
// this entire terminal Device until process exit. No user callback is used
// again after shutdown. A compute-specific failure also disables new maps.
static std::atomic<Device*> device_quarantine_list{nullptr};
struct ComputeQueueOps {
    Device *d;
    bool removed()const{return d->device&&FAILED(d->device->GetDeviceRemovedReason());}
    void execute(){ID3D12CommandList*lists[]={d->compute.list.Get()};d->queue->ExecuteCommandLists(1,lists);}
    bool signal(uint64_t n){return SUCCEEDED(d->queue->Signal(d->compute.fence.Get(),n));}
    hue_compute::Completion wait(uint64_t n){
        using hue_compute::Completion;
        auto&c=d->compute;
        if(removed())return Completion::removed;
        UINT64 done=c.fence->GetCompletedValue();
        if(done==UINT64_MAX)return removed()?Completion::removed:Completion::unknown;
        if(done>=n)return Completion::complete;
        if(SUCCEEDED(c.fence->SetEventOnCompletion(n,c.event)))
            (void)WaitForSingleObject(c.event,30000);
        // Re-read the actual fence even after timeout/error. Never infer
        // completion from the event alone or the reserved removed sentinel.
        done=c.fence->GetCompletedValue();
        if(done==UINT64_MAX)return removed()?Completion::removed:Completion::unknown;
        if(removed())return Completion::removed;
        return done>=n?Completion::complete:Completion::unknown;
    }
};
static rhi_result_t error(Device*d,HRESULT hr,const char*op){if(SUCCEEDED(hr))return RHI_OK;if(d&&d->log){char m[192];snprintf(m,sizeof m,"D3D12 %s failed HRESULT=0x%08lx",op,(unsigned long)hr);d->log(d->user,m);}return hr==E_OUTOFMEMORY?RHI_ERROR_OUT_OF_MEMORY:RHI_ERROR_BACKEND;}
static D3D12_HEAP_PROPERTIES heap(D3D12_HEAP_TYPE t){D3D12_HEAP_PROPERTIES h{};h.Type=t;h.CreationNodeMask=h.VisibleNodeMask=1;return h;}
static D3D12_RESOURCE_DESC image(UINT w,UINT h,DXGI_FORMAT format,D3D12_RESOURCE_FLAGS flags){D3D12_RESOURCE_DESC x{};x.Dimension=D3D12_RESOURCE_DIMENSION_TEXTURE2D;x.Width=w;x.Height=h;x.DepthOrArraySize=1;x.MipLevels=1;x.Format=format;x.SampleDesc.Count=1;x.Layout=D3D12_TEXTURE_LAYOUT_UNKNOWN;x.Flags=flags;return x;}
static D3D12_RESOURCE_DESC buffer(UINT64 n){D3D12_RESOURCE_DESC x{};x.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;x.Width=n;x.Height=1;x.DepthOrArraySize=1;x.MipLevels=1;x.SampleDesc.Count=1;x.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;return x;}
static void transition(Device*d,ID3D12Resource*r,D3D12_RESOURCE_STATES old,D3D12_RESOURCE_STATES next){if(old==next)return;D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;b.Transition={r,D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,old,next};d->cmd->ResourceBarrier(1,&b);}
struct GraphicsQueueOps {
    Device*d;
    HRESULT present=S_OK;
    bool removed()const{return d->device&&FAILED(d->device->GetDeviceRemovedReason());}
    void execute(){
        ID3D12CommandList*ls[]={d->cmd.Get()};d->queue->ExecuteCommandLists(1,ls);
        if(d->swap_used)present=d->swap->Present(0,d->tearing?DXGI_PRESENT_ALLOW_TEARING:0);
    }
    bool signal(uint64_t value){return error(d,d->queue->Signal(d->fence.Get(),value),"Signal")==RHI_OK;}
    hue_frame::Completion wait(uint64_t value){
        using hue_frame::Completion;
        if(!value)return Completion::complete;
        if(!d->fence||!d->event||value>d->graphics.accepted)return Completion::unknown;
        UINT64 done=d->fence->GetCompletedValue();
        if(done==UINT64_MAX)return removed()?Completion::removed:Completion::unknown;
        if(done>=value)return Completion::complete;
        if(SUCCEEDED(d->fence->SetEventOnCompletion(value,d->event)))
            (void)WaitForSingleObject(d->event,30000);
        done=d->fence->GetCompletedValue();
        if(removed())return Completion::removed;
        return done!=UINT64_MAX&&done>=value?Completion::complete:Completion::unknown;
    }
};
static rhi_result_t wait(Device*d,UINT64 value){
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(!value)return RHI_OK;
    GraphicsQueueOps ops{d};
    if(ops.wait(value)==hue_frame::Completion::complete)return RHI_OK;
    d->failed=true;
    if(d->log)d->log(d->user,"D3D12 graphics fence completion unproved");
    return RHI_ERROR_BACKEND;
}
static rhi_result_t idle(Device*d){return wait(d,d->graphics.accepted);}
template<class T,size_t N> static unsigned vacant(const std::array<T,N>&a){for(unsigned i=0;i<N;++i)if(!a[i].live&&a[i].generation<=generation_max)return i;return UINT_MAX;}
static uint32_t handle(unsigned kind,unsigned slot,uint32_t gen){return (gen<<generation_shift)|(kind<<kind_shift)|slot;}
template<class T,size_t N> static T* find(std::array<T,N>&a,unsigned kind,uint32_t h){unsigned i=h&RHI_HANDLE_SLOT_MASK;if(!h||i>=N||((h>>kind_shift)&3)!=kind||!a[i].live||a[i].generation!=(h>>generation_shift))return nullptr;return &a[i];}
template<class T> static void retire(T&t){uint32_t gen=t.generation+1;t=T{};t.generation=gen;}
static void retire(Buffer&b){uint32_t gen=b.access?b.ordinary_generation:b.generation+1;b=Buffer{};b.generation=gen;}
static void collect(Device*d,UINT64 completed){
    while(d->pending_count){
        auto &entry=d->pending[d->pending_head];
        if(entry.fence>completed)break;
        d->pending_head=(d->pending_head+1)%d->pending.size();
        --d->pending_count;
        entry.release(entry.slot);
    }
}
template<class T> static void defer(Device*d,T&slot){
    if(!d->graphics.accepted){retire(slot);return;}
    slot.live=false;
    slot.generation+=generation_max+1; // quarantine from all vacant-slot scans
    auto tail=(d->pending_head+d->pending_count++)%d->pending.size();
    d->pending[tail]={d->graphics.accepted,&slot,[](void*ptr){
        auto &item=*static_cast<T*>(ptr);
        item.generation-=generation_max+1;
        retire(item);
    }};
    d->pending_fence=d->graphics.accepted;
}
static rhi_result_t drain_pending(Device*d){
    auto rc=wait(d,d->pending_fence);
    if(!rc)collect(d,d->pending_fence);
    return rc;
}
static D3D12_CPU_DESCRIPTOR_HANDLE cpu(ID3D12DescriptorHeap*h,UINT i,UINT stride){auto x=h->GetCPUDescriptorHandleForHeapStart();x.ptr+=(SIZE_T)i*stride;return x;}
static DXGI_FORMAT target_format(uint32_t f){switch(f){case RHI_TARGET_FORMAT_RGBA8_UNORM:return DXGI_FORMAT_R8G8B8A8_UNORM;case RHI_TARGET_FORMAT_RGBA8_SRGB:return DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;case RHI_TARGET_FORMAT_RGBA16_FLOAT:return DXGI_FORMAT_R16G16B16A16_FLOAT;case RHI_TARGET_FORMAT_R8_UNORM:return DXGI_FORMAT_R8_UNORM;default:return DXGI_FORMAT_UNKNOWN;}}
static rhi_result_t create_swap_images(Device*d){
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);
    for(UINT i=0;i<swap_images;++i){
        auto&im=d->swap_image[i];
        HRESULT h=d->swap->GetBuffer(i,IID_PPV_ARGS(&im.color));if(FAILED(h))return error(d,h,"swapchain image");
        D3D12_RENDER_TARGET_VIEW_DESC rv{};rv.Format=swap_format;rv.ViewDimension=D3D12_RTV_DIMENSION_TEXTURE2D;
        d->device->CreateRenderTargetView(im.color.Get(),&rv,cpu(d->rtv_heap.Get(),targets+i,d->rtv_stride));
        auto z=image(d->swap_width,d->swap_height,depth_format,D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        if(FAILED(h=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&z,D3D12_RESOURCE_STATE_DEPTH_WRITE,nullptr,IID_PPV_ARGS(&im.depth))))return error(d,h,"swapchain depth");
        D3D12_DEPTH_STENCIL_VIEW_DESC dv{};dv.Format=depth_format;dv.ViewDimension=D3D12_DSV_DIMENSION_TEXTURE2D;
        d->device->CreateDepthStencilView(im.depth.Get(),&dv,cpu(d->dsv_heap.Get(),targets+i,d->dsv_stride));
    }
    d->swap_ready=true;return RHI_OK;
}
static rhi_result_t ensure_swap(Device*d){
    if(!d->hwnd)return RHI_OK;
    if(!IsWindow(d->hwnd))return RHI_ERROR_INVALID_STATE;
    if(IsIconic(d->hwnd))return RHI_SKIP;
    RECT rc{};if(!GetClientRect(d->hwnd,&rc))return RHI_ERROR_BACKEND;
    if(rc.right<=rc.left||rc.bottom<=rc.top)return RHI_SKIP;
    UINT w=(UINT)(rc.right-rc.left),h=(UINT)(rc.bottom-rc.top);if(w>16384||h>16384)return RHI_ERROR_LIMIT;
    if(d->swap&&d->swap_ready&&w==d->swap_width&&h==d->swap_height)return RHI_OK;
    auto status=idle(d);if(status)return status;
    d->swap_ready=false;
    if(!d->swap){
        DXGI_SWAP_CHAIN_DESC1 desc{};desc.Width=w;desc.Height=h;desc.Format=swap_resource_format;desc.SampleDesc.Count=1;desc.BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT;desc.BufferCount=swap_images;desc.SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD;desc.Flags=d->tearing?DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING:0;
        ComPtr<IDXGISwapChain1> swap;HRESULT hres=d->factory->CreateSwapChainForHwnd(d->queue.Get(),d->hwnd,&desc,nullptr,nullptr,&swap);if(FAILED(hres))return error(d,hres,"CreateSwapChainForHwnd");
        if(FAILED(hres=swap.As(&d->swap)))return error(d,hres,"swapchain3");
        (void)d->factory->MakeWindowAssociation(d->hwnd,DXGI_MWA_NO_ALT_ENTER);
    }else{
        for(auto&im:d->swap_image)im=SwapImage{};
        HRESULT hres=d->swap->ResizeBuffers(swap_images,w,h,swap_resource_format,d->tearing?DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING:0);if(FAILED(hres))return error(d,hres,"ResizeBuffers");
    }
    d->swap_width=w;d->swap_height=h;return create_swap_images(d);
}
static void quarantine(Device*d,const char*message){
    if(d->log)d->log(d->user,message);
    d->log=nullptr;d->user=nullptr;
    Device*head=device_quarantine_list.load(std::memory_order_relaxed);
    do{d->quarantine_next=head;}while(!device_quarantine_list.compare_exchange_weak(head,d,std::memory_order_release,std::memory_order_relaxed));
}
static void cleanup(Device*d){
    if(!d)return;
    bool removed=false;
    if(d->compute.completion.submitted){
        ComputeQueueOps ops{d};
        const auto drained=hue_compute::drain(d->compute.completion,ops);
        removed=drained==hue_compute::Completion::removed;
        if(drained==hue_compute::Completion::unknown){
            compute_quarantined.store(true,std::memory_order_release);
            quarantine(d,"D3D12 compute queue completion unproved; retaining failed device until process teardown");
            return;
        }
    }
    if(!removed){
        GraphicsQueueOps ops{d};
        const auto drained=hue_frame::drain(d->graphics,ops);
        if(drained==hue_frame::Completion::unknown){
            quarantine(d,"D3D12 graphics queue completion unproved; retaining failed device until process teardown");
            return;
        }
    }
    if(d->device&&d->log){ComPtr<ID3D12InfoQueue> info;if(SUCCEEDED(d->device.As(&info))){
        const UINT64 n=info->GetNumStoredMessages();for(UINT64 i=0;i<n;++i){
            SIZE_T bytes=0;if(FAILED(info->GetMessage(i,nullptr,&bytes))||!bytes)continue;
            std::vector<char> storage;try{storage.resize(bytes);}catch(...){break;}
            auto*m=reinterpret_cast<D3D12_MESSAGE*>(storage.data());if(FAILED(info->GetMessage(i,m,&bytes)))continue;
            if(m->Severity<=D3D12_MESSAGE_SEVERITY_ERROR){d->log(d->user,"D3D12 validation ERROR");d->log(d->user,m->pDescription);}
        }
    }}
    if(d->event)CloseHandle(d->event);delete d;
}
/* Resolve the exact already-selected adapter, not an unrelated enumeration.
 * The locally unique LUID is used only for this lookup and never returned. */
static rhi_result_t cache_identity(const void*s,rhi_cache_identity_t*out){
    const auto*d=static_cast<const Device*>(s);
    if(d->failed||FAILED(d->device->GetDeviceRemovedReason()))return RHI_ERROR_BACKEND;
#ifdef HUE_DXCORE_IDENTITY
    DXGI_ADAPTER_DESC1 desc{};
    if(FAILED(d->adapter->GetDesc1(&desc)))return RHI_ERROR_UNSUPPORTED;
    const LUID actual=d->device->GetAdapterLuid();
    if(actual.LowPart!=desc.AdapterLuid.LowPart||actual.HighPart!=desc.AdapterLuid.HighPart)return RHI_ERROR_UNSUPPORTED;
    HMODULE module=LoadLibraryExW(L"dxcore.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
    if(!module)return RHI_ERROR_UNSUPPORTED;
    uint64_t driver_version=0;
    uint32_t driver_model=0;
    size_t version_size=0,model_size=0;
    bool valid=false;
    {
        using CreateFactory=HRESULT(WINAPI*)(REFIID,void**);
        const auto create=reinterpret_cast<CreateFactory>(GetProcAddress(module,"DXCoreCreateAdapterFactory"));
        ComPtr<IDXCoreAdapterFactory> factory;
        ComPtr<IDXCoreAdapter> adapter;
        valid=create&&SUCCEEDED(create(IID_PPV_ARGS(&factory)))&&factory&&
            SUCCEEDED(factory->GetAdapterByLuid(actual,IID_PPV_ARGS(&adapter)))&&adapter&&adapter->IsValid()&&
            adapter->IsPropertySupported(DXCoreAdapterProperty::DriverVersion)&&
            adapter->IsPropertySupported(DXCoreAdapterProperty::KmdModelVersion)&&
            SUCCEEDED(adapter->GetPropertySize(DXCoreAdapterProperty::DriverVersion,&version_size))&&version_size==sizeof driver_version&&
            SUCCEEDED(adapter->GetPropertySize(DXCoreAdapterProperty::KmdModelVersion,&model_size))&&model_size==sizeof driver_model&&
            SUCCEEDED(adapter->GetProperty(DXCoreAdapterProperty::DriverVersion,sizeof driver_version,&driver_version))&&
            SUCCEEDED(adapter->GetProperty(DXCoreAdapterProperty::KmdModelVersion,sizeof driver_model,&driver_model))&&
            driver_version&&driver_model&&adapter->IsValid();
    } // Release all COM interfaces before unloading DXCore.
    FreeLibrary(module);
    if(!valid)return RHI_ERROR_UNSUPPORTED;
    D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
    if(FAILED(d->device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS,&opts,sizeof opts)))return RHI_ERROR_UNSUPPORTED;
    const D3D_FEATURE_LEVEL levels[]={D3D_FEATURE_LEVEL_12_2,D3D_FEATURE_LEVEL_12_1,D3D_FEATURE_LEVEL_12_0};
    D3D12_FEATURE_DATA_FEATURE_LEVELS fl{3,levels,D3D_FEATURE_LEVEL_12_0};
    if(FAILED(d->device->CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS,&fl,sizeof fl)))return RHI_ERROR_UNSUPPORTED;
    // Current Hue DXIL artifact ceiling is SM6.5; query the highest supported
    // version at or below that ceiling, without changing the existing gate.
    D3D12_FEATURE_DATA_SHADER_MODEL sm{};
    bool shader_known=false;
    for(UINT version=UINT(D3D_SHADER_MODEL_6_5);version>=UINT(D3D_SHADER_MODEL_6_0);--version){
        sm.HighestShaderModel=D3D_SHADER_MODEL(version);
        if(SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL,&sm,sizeof sm))&&
            sm.HighestShaderModel>=D3D_SHADER_MODEL_6_0){shader_known=true;break;}
    }
    if(!shader_known)return RHI_ERROR_UNSUPPORTED;
    rhi_cache_identity_t value{};
    value.schema=RHI_CACHE_IDENTITY_SCHEMA;value.backend=RHI_CACHE_IDENTITY_D3D12;
    value.vendor_id=desc.VendorId;value.device_id=desc.DeviceId;
    value.subsystem_id=desc.SubSysId;value.revision=desc.Revision;
    value.api_version=12;value.driver_version=driver_version;value.driver_implementation=driver_model;
    value.feature_level=UINT(fl.MaxSupportedFeatureLevel);value.shader_model=UINT(sm.HighestShaderModel);
    value.binding_tier=UINT(opts.ResourceBindingTier);value.node_count=d->device->GetNodeCount();
    value.bindless=1;
    value.feature_flags=compute_quarantined.load(std::memory_order_acquire)?0:RHI_CACHE_FEATURE_COMPUTE;
    if(FAILED(d->device->GetDeviceRemovedReason()))return RHI_ERROR_BACKEND;
    *out=value;
    return RHI_OK;
#else
    (void)out;
    return RHI_ERROR_UNSUPPORTED;
#endif
}
static uint32_t query_target_caps(const Device*d);
static rhi_result_t init(const rhi_device_desc_t*desc,void**out){
    *out=nullptr;if(desc->force_bindful_fallback||desc->surface.create)return RHI_ERROR_UNSUPPORTED;
    Device*d=new(std::nothrow) Device;if(!d)return RHI_ERROR_OUT_OF_MEMORY;d->log=desc->log;d->user=desc->log_user;d->hwnd=static_cast<HWND>(desc->surface.win32_hwnd);
    auto bad=[&](HRESULT hr,const char*op){auto rc=error(d,hr,op);cleanup(d);return rc;};
    if(desc->enable_validation){ComPtr<ID3D12Debug> debug;HRESULT h=D3D12GetDebugInterface(IID_PPV_ARGS(&debug));if(FAILED(h)){cleanup(d);return RHI_ERROR_UNSUPPORTED;}debug->EnableDebugLayer();}
    HRESULT h=CreateDXGIFactory2(0,IID_PPV_ARGS(&d->factory));if(FAILED(h))return bad(h,"factory");
    BOOL tearing=FALSE;d->tearing=SUCCEEDED(d->factory->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING,&tearing,sizeof tearing))&&tearing;
    for(UINT i=0;d->factory->EnumAdapterByGpuPreference(i,DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,IID_PPV_ARGS(&d->adapter))==S_OK;++i){
        DXGI_ADAPTER_DESC1 info{};d->adapter->GetDesc1(&info);
        if(!(info.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)&&SUCCEEDED(D3D12CreateDevice(d->adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d->device))))break;
        d->adapter.Reset();
    }
    if(!d->device){cleanup(d);return RHI_ERROR_UNSUPPORTED;}
    D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};D3D12_FEATURE_DATA_SHADER_MODEL sm{D3D_SHADER_MODEL_6_0};
    if(FAILED(d->device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS,&opts,sizeof opts))||opts.ResourceBindingTier<D3D12_RESOURCE_BINDING_TIER_3||FAILED(d->device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL,&sm,sizeof sm))||sm.HighestShaderModel<D3D_SHADER_MODEL_6_0){cleanup(d);return RHI_ERROR_UNSUPPORTED;}
    d->target_caps=query_target_caps(d);
    D3D12_COMMAND_QUEUE_DESC q{};q.Type=D3D12_COMMAND_LIST_TYPE_DIRECT;
    if(FAILED(h=d->device->CreateCommandQueue(&q,IID_PPV_ARGS(&d->queue))))return bad(h,"queue");
    for(auto&f:d->frame)if(FAILED(h=d->device->CreateCommandAllocator(q.Type,IID_PPV_ARGS(&f.allocator))))return bad(h,"allocator");
    if(FAILED(h=d->device->CreateCommandList(0,q.Type,d->frame[0].allocator.Get(),nullptr,IID_PPV_ARGS(&d->cmd))))return bad(h,"list");
    if(FAILED(h=d->cmd->Close()))return bad(h,"close");
    if(FAILED(h=d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&d->fence))))return bad(h,"fence");
    d->event=CreateEventW(nullptr,FALSE,FALSE,nullptr);if(!d->event){cleanup(d);return RHI_ERROR_BACKEND;}
    D3D12_DESCRIPTOR_HEAP_DESC hd{};hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;hd.NumDescriptors=compact_heap_base+compact_descriptors;hd.Flags=D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    if(FAILED(h=d->device->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&d->resource_heap))))return bad(h,"resource heap");d->resource_stride=d->device->GetDescriptorHandleIncrementSize(hd.Type);
    hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;hd.NumDescriptors=samplers;
    if(FAILED(h=d->device->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&d->sampler_heap))))return bad(h,"sampler heap");d->sampler_stride=d->device->GetDescriptorHandleIncrementSize(hd.Type);
    hd.Flags=D3D12_DESCRIPTOR_HEAP_FLAG_NONE;hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_RTV;hd.NumDescriptors=targets+swap_images;
    if(FAILED(h=d->device->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&d->rtv_heap))))return bad(h,"RTV heap");d->rtv_stride=d->device->GetDescriptorHandleIncrementSize(hd.Type);
    hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_DSV;if(FAILED(h=d->device->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&d->dsv_heap))))return bad(h,"DSV heap");d->dsv_stride=d->device->GetDescriptorHandleIncrementSize(hd.Type);
    if(SUCCEEDED(d->queue->GetTimestampFrequency(&d->timestamp_hz))&&d->timestamp_hz){
        D3D12_QUERY_HEAP_DESC qh{};qh.Type=D3D12_QUERY_HEAP_TYPE_TIMESTAMP;qh.Count=2*frames;
        auto hp=heap(D3D12_HEAP_TYPE_READBACK);auto bd=buffer(sizeof(UINT64)*2*frames);
        if(FAILED(d->device->CreateQueryHeap(&qh,IID_PPV_ARGS(&d->timestamp_heap)))||FAILED(d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&bd,D3D12_RESOURCE_STATE_COPY_DEST,nullptr,IID_PPV_ARGS(&d->timestamp_readback)))){d->timestamp_heap.Reset();d->timestamp_readback.Reset();d->timestamp_hz=0;}
    }
    auto ready=ensure_swap(d);if(ready<0){cleanup(d);return ready;}
    *out=d;return RHI_OK;
}
static void shutdown(void*s){cleanup(static_cast<Device*>(s));}
static uint32_t bindless(const void*){return 1;}
static rhi_result_t begin_recording(Device*,bool);
static rhi_result_t begin_frame(void*);
static rhi_result_t end_frame(void*);
static rhi_result_t new_buffer(Device*d,size_t size,D3D12_HEAP_TYPE type,D3D12_RESOURCE_STATES state,ComPtr<ID3D12Resource>&out){
    auto hp=heap(type);auto desc=buffer((size+3u)&~size_t(3));return error(d,d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&desc,state,nullptr,IID_PPV_ARGS(&out)),"buffer");
}
#include "rhi_d3d12_compute.h"
static rhi_result_t upload_bytes(Device*d,const void*src,size_t size,ComPtr<ID3D12Resource>&out){
    auto rc=new_buffer(d,size,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ,out);if(rc)return rc;
    void*dst=nullptr;D3D12_RANGE empty{};HRESULT h=out->Map(0,&empty,&dst);if(FAILED(h))return error(d,h,"upload map");if(src)memcpy(dst,src,size);else memset(dst,0,size);if(size&3u)memset(static_cast<char*>(dst)+size,0,4-(size&3u));out->Unmap(0,nullptr);return RHI_OK;
}
static rhi_result_t stage(Device*d,const ComPtr<ID3D12Resource>&resource){
    try{d->frame[d->current].staging.push_back(resource);}catch(...){return RHI_ERROR_OUT_OF_MEMORY;}return RHI_OK;
}
static void buffer_srv(Device*d,unsigned slot,const Buffer&b){
    D3D12_SHADER_RESOURCE_VIEW_DESC v{};v.Format=DXGI_FORMAT_R32_TYPELESS;v.ViewDimension=D3D12_SRV_DIMENSION_BUFFER;v.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;v.Buffer.FirstElement=b.offset/4;v.Buffer.NumElements=(UINT)((b.size+3)/4);v.Buffer.Flags=D3D12_BUFFER_SRV_FLAG_RAW;d->device->CreateShaderResourceView(b.data.Get(),&v,cpu(d->resource_heap.Get(),slot,d->resource_stride));
}
static unsigned vacant_buffer(Device*d,unsigned begin,unsigned end){for(unsigned i=begin;i<end;++i)if(!d->buffer_slot[i].live&&d->buffer_slot[i].generation<=(i<persistent_buffers?ordinary_buffer_generation_max:generation_max))return i;return UINT_MAX;}
static bool valid_buffer_size(size_t n){return n&&n<=((size_t)UINT32_MAX)*4u&&n<=SIZE_MAX-3u;}
static rhi_result_t create_buffer(void*s,const rhi_buffer_desc_t*desc,rhi_buffer_t*out){
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;if(!d->graphics.can_submit())return RHI_ERROR_LIMIT;if(!valid_buffer_size(desc->size))return RHI_ERROR_LIMIT;unsigned i=vacant_buffer(d,0,persistent_buffers);if(i==UINT_MAX){
        if(!d->pending_count)return RHI_ERROR_LIMIT;
        auto rc=drain_pending(d);
        if(rc)return rc;
        return create_buffer(s,desc,out);
    }

    Buffer b;b.generation=d->buffer_slot[i].generation;b.size=desc->size;ComPtr<ID3D12Resource> staging;
    auto rc=upload_bytes(d,desc->data,desc->size,staging);if(rc)return rc;
    if((rc=new_buffer(d,desc->size,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COPY_DEST,b.data)))return rc;
    if((rc=begin_recording(d,false)))return rc;
    // begin_recording proved retirement before clearing these fixed slots.
    // Both local objects remain frame-owned on an unsuccessful submission/wait.
    auto&owned=d->frame[d->current].transfer;owned[0]=staging;owned[1]=b.data;
    d->cmd->CopyBufferRegion(b.data.Get(),0,staging.Get(),0,(desc->size+3)&~size_t(3));
    transition(d,b.data.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_GENERIC_READ);
    if((rc=end_frame(d))||(rc=idle(d)))return rc;owned={};b.live=true;buffer_srv(d,i,b);d->buffer_slot[i]=std::move(b);*out=handle(buffer_kind,i,d->buffer_slot[i].generation);return RHI_OK;
}
// Copy sources and raw SRVs share a fence-owned page. Raw views need
// 16-byte starts and expose whole words, even for odd-sized payloads.
static rhi_result_t write_upload(Device*d,const void*data,size_t size,bool view,
                                 ID3D12Resource*&source,size_t&source_offset){
    auto &page = d->frame[d->current].updates;
    size_t start = view ? (page.used + 15) & ~size_t(15) : page.used;
    size_t bytes = (size + 3) & ~size_t(3);
    // Grow geometrically for dynamic meshes. Commands already recorded still
    // reference the old allocation, so keep it through this frame's fence.
    if (bytes > page.capacity - start && bytes <= UpdatePage::limit &&
        page.capacity < UpdatePage::limit) {
        if (page.mapped) {
            if (page.used) {
                auto rc = stage(d, page.resource);
                if (rc) return rc;
            }
            page.resource->Unmap(0, nullptr);
            page.resource.Reset();
            page.mapped = nullptr;
        }
        do { page.capacity *= 2; }
        while (page.capacity < start + bytes && page.capacity < UpdatePage::limit);
        start = page.used = 0;
    }
    if (bytes <= page.capacity - start) {
        if (!page.mapped) {
            ComPtr<ID3D12Resource> resource;
            auto rc = new_buffer(d, page.capacity, D3D12_HEAP_TYPE_UPLOAD,
                                 D3D12_RESOURCE_STATE_GENERIC_READ, resource);
            if (rc) return rc;
            D3D12_RANGE no_read{};
            void *mapping = nullptr;
            HRESULT hr = resource->Map(0, &no_read, &mapping);
            if (FAILED(hr)) return error(d,hr,"map update page");
            page.resource = std::move(resource);
            page.mapped = static_cast<unsigned char *>(mapping);
        }
        source = page.resource.Get();
        source_offset = start;
        auto *dst = page.mapped + start;
        if (data) memcpy(dst, data, size);
        else memset(dst, 0, size);
        if (bytes != size) memset(dst+size, 0, bytes-size);
        page.used = start + bytes;
    } else {
        ComPtr<ID3D12Resource> upload;
        auto rc = upload_bytes(d, data, size, upload);
        if (rc) return rc;
        if ((rc = stage(d, upload))) return rc;
        source = upload.Get();
        source_offset = 0;
    }
    return RHI_OK;
}
static rhi_result_t upload_buffer(void*s,const void*src,size_t size,rhi_buffer_t*out){
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;if(!valid_buffer_size(size))return RHI_ERROR_LIMIT;unsigned begin=persistent_buffers+d->current*transient_buffers,i=vacant_buffer(d,begin,begin+transient_buffers);if(i==UINT_MAX)return RHI_ERROR_LIMIT;
    Buffer b;b.generation=d->buffer_slot[i].generation;b.size=size;b.transient=true;
    ID3D12Resource *source;
    auto rc=write_upload(d,src,size,true,source,b.offset);
    if(rc)return rc;
    b.data=source;
    b.live=true;buffer_srv(d,i,b);d->buffer_slot[i]=std::move(b);*out=handle(buffer_kind,i,d->buffer_slot[i].generation);return RHI_OK;
}
static rhi_result_t update_buffer(void*s,rhi_buffer_t h,size_t offset,const void*data,size_t size){
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;auto*b=find(d->buffer_slot,buffer_kind,h);if(!b)return RHI_ERROR_INVALID_HANDLE;if(b->transient)return RHI_ERROR_INVALID_STATE;if(offset>b->size||size>b->size-offset)return RHI_ERROR_INVALID_ARGUMENT;
    ID3D12Resource *source;
    size_t source_offset;
    auto rc=write_upload(d,data,size,false,source,source_offset);
    if(rc)return rc;
    transition(d,b->data.Get(),D3D12_RESOURCE_STATE_GENERIC_READ,D3D12_RESOURCE_STATE_COPY_DEST);
    d->cmd->CopyBufferRegion(b->data.Get(),offset,source,source_offset,size);
    transition(d,b->data.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_GENERIC_READ);
    b->compact_owner=0;b->compact_epoch=0;return RHI_OK;
}
static rhi_result_t destroy_buffer(void*s,rhi_buffer_t h){auto*d=static_cast<Device*>(s);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;auto*b=find(d->buffer_slot,buffer_kind,h);if(!b)return RHI_ERROR_INVALID_HANDLE;if(b->transient||(b->access&&d->recording))return RHI_ERROR_INVALID_STATE;defer(d,*b);return RHI_OK;}
static rhi_result_t texture_chain(void*s,uint32_t w,uint32_t h,uint32_t format,uint32_t levels,const void*data,size_t size,rhi_texture_t*out){
    *out=0;
    if(format!=RHI_TEXTURE_RGBA8_UNORM&&format!=RHI_TEXTURE_RGBA8_SRGB)return RHI_ERROR_UNSUPPORTED;
    if(!data)return RHI_ERROR_INVALID_ARGUMENT;
    if(w>D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION||h>D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION)return RHI_ERROR_LIMIT;
    rhi_texture_level_t layout[RHI_MAX_TEXTURE_LEVELS];
    size_t required=0;auto rc=rhi_texture_chain_layout(w,h,format,levels,layout,&required);
    if(rc)return rc;if(required!=size)return RHI_ERROR_INVALID_ARGUMENT;
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;
    if(!d->graphics.can_submit())return RHI_ERROR_LIMIT;
    unsigned i=vacant(d->texture);if(i==UINT_MAX){
        if(!d->pending_count)return RHI_ERROR_LIMIT;
        rc=drain_pending(d);if(rc)return rc;
        return texture_chain(s,w,h,format,levels,data,size,out);
    }
    // Each texture has one immutable sampling format: a typed sRGB or UNORM
    // resource, and the matching typed SRV. No cross-format reinterpretation.
    const auto fmt=format==RHI_TEXTURE_RGBA8_SRGB?DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:DXGI_FORMAT_R8G8B8A8_UNORM;
    auto desc=image(w,h,fmt,D3D12_RESOURCE_FLAG_NONE);desc.MipLevels=static_cast<UINT16>(levels);
    Texture tx;tx.generation=d->texture[i].generation;
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);
    HRESULT hr=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_COPY_DEST,nullptr,IID_PPV_ARGS(&tx.image));
    if(FAILED(hr))return error(d,hr,"texture chain");
    std::array<D3D12_PLACED_SUBRESOURCE_FOOTPRINT,RHI_MAX_TEXTURE_LEVELS> footprints{};
    std::array<UINT,RHI_MAX_TEXTURE_LEVELS> rows{};
    std::array<UINT64,RHI_MAX_TEXTURE_LEVELS> row_bytes{};
    UINT64 bytes=0;
    d->device->GetCopyableFootprints(&desc,0,levels,0,footprints.data(),rows.data(),row_bytes.data(),&bytes);
    if(!bytes||bytes>SIZE_MAX-3u)return RHI_ERROR_LIMIT;
    for(UINT level=0;level<levels;++level){
        const auto&l=layout[level];const auto&fp=footprints[level];const auto&f=fp.Footprint;
        const UINT64 row=(UINT64)l.width*4u;
        if(f.Width!=l.width||f.Height!=l.height||f.Depth!=1||rows[level]!=l.height||row_bytes[level]!=row||
           f.RowPitch<row||fp.Offset>bytes||row>bytes-fp.Offset||
           (UINT64)(l.height-1u)*f.RowPitch>bytes-fp.Offset-row||
           fp.Offset%D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT||f.RowPitch%D3D12_TEXTURE_DATA_PITCH_ALIGNMENT)
            return RHI_ERROR_BACKEND;
    }
    ComPtr<ID3D12Resource> staging;
    rc=new_buffer(d,(size_t)bytes,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ,staging);if(rc)return rc;
    void*mapped=nullptr;D3D12_RANGE empty{};
    if(FAILED(hr=staging->Map(0,&empty,&mapped)))return error(d,hr,"texture chain upload map");
    const auto*source=static_cast<const char*>(data);auto*destination=static_cast<char*>(mapped);
    for(UINT level=0;level<levels;++level){
        const auto&l=layout[level];const auto&fp=footprints[level];const size_t row=(size_t)l.width*4u;
        for(UINT y=0;y<l.height;++y)
            memcpy(destination+(size_t)fp.Offset+(size_t)y*fp.Footprint.RowPitch,source+l.offset+(size_t)y*row,row);
    }
    staging->Unmap(0,nullptr);
    // Reserve while idle; begin_recording waits and clears this same frame
    // slot. Both GPU objects stay fence-owned even if submission/wait fails.
    auto&owned=d->frame[d->current].staging;
    try{owned.reserve(2);}catch(...){return RHI_ERROR_OUT_OF_MEMORY;}
    if((rc=begin_recording(d,false)))return rc;
    owned.push_back(staging);owned.push_back(tx.image);
    D3D12_TEXTURE_COPY_LOCATION dst{};dst.pResource=tx.image.Get();dst.Type=D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    D3D12_TEXTURE_COPY_LOCATION src{};src.pResource=staging.Get();src.Type=D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    for(UINT level=0;level<levels;++level){
        dst.SubresourceIndex=level;src.PlacedFootprint=footprints[level];
        d->cmd->CopyTextureRegion(&dst,0,0,0,&src,nullptr);
    }
    transition(d,tx.image.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
    if((rc=end_frame(d))||(rc=idle(d)))return rc;
    // No descriptor or live generation becomes visible until upload completed.
    owned.clear();
    D3D12_SHADER_RESOURCE_VIEW_DESC v{};v.Format=fmt;v.ViewDimension=D3D12_SRV_DIMENSION_TEXTURE2D;
    v.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;v.Texture2D.MipLevels=levels;
    d->device->CreateShaderResourceView(tx.image.Get(),&v,cpu(d->resource_heap.Get(),buffers+i,d->resource_stride));
    tx.live=true;d->texture[i]=std::move(tx);*out=handle(texture_kind,i,d->texture[i].generation);return RHI_OK;
}
static rhi_result_t create_texture(void*s,const rhi_texture_desc_t*desc,rhi_texture_t*out){
    *out=0;
    size_t bytes=0;auto rc=rhi_texture_chain_layout(desc->width,desc->height,RHI_TEXTURE_RGBA8_SRGB,1,nullptr,&bytes);
    return rc?rc:texture_chain(s,desc->width,desc->height,RHI_TEXTURE_RGBA8_SRGB,1,desc->rgba8,bytes,out);
}
static rhi_result_t destroy_texture(void*s,rhi_texture_t h){auto*d=static_cast<Device*>(s);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;auto*t=find(d->texture,texture_kind,h);if(!t)return RHI_ERROR_INVALID_HANDLE;if(t->owner!=UINT_MAX)return RHI_ERROR_INVALID_STATE;defer(d,*t);return RHI_OK;}
static rhi_result_t create_sampler(void*s,const rhi_sampler_desc_t*desc,rhi_sampler_t*out){auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;unsigned i=vacant(d->sampler);if(i==UINT_MAX){
        if(!d->pending_count)return RHI_ERROR_LIMIT;
        auto rc=drain_pending(d);
        if(rc)return rc;
        return create_sampler(s,desc,out);
    }
    D3D12_SAMPLER_DESC v{};v.Filter=desc->filter==RHI_FILTER_LINEAR?D3D12_FILTER_MIN_MAG_MIP_LINEAR:D3D12_FILTER_MIN_MAG_MIP_POINT;v.AddressU=v.AddressV=v.AddressW=desc->address==RHI_ADDRESS_REPEAT?D3D12_TEXTURE_ADDRESS_MODE_WRAP:D3D12_TEXTURE_ADDRESS_MODE_CLAMP;v.MaxLOD=D3D12_FLOAT32_MAX;v.MaxAnisotropy=1;v.ComparisonFunc=D3D12_COMPARISON_FUNC_ALWAYS;d->device->CreateSampler(&v,cpu(d->sampler_heap.Get(),i,d->sampler_stride));d->sampler[i].live=true;*out=handle(sampler_kind,i,d->sampler[i].generation);return RHI_OK;}
static rhi_result_t destroy_sampler(void*s,rhi_sampler_t h){auto*d=static_cast<Device*>(s);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;auto*x=find(d->sampler,sampler_kind,h);if(!x)return RHI_ERROR_INVALID_HANDLE;defer(d,*x);return RHI_OK;}
static rhi_result_t begin_swap_pass(void*s,const rhi_pass_desc_t*desc){
    auto*d=static_cast<Device*>(s);if(!d->swap||!d->swap_ready)return RHI_ERROR_UNSUPPORTED;
    auto&im=d->swap_image[d->swap_index];transition(d,im.color.Get(),D3D12_RESOURCE_STATE_PRESENT,D3D12_RESOURCE_STATE_RENDER_TARGET);
    auto r=cpu(d->rtv_heap.Get(),targets+d->swap_index,d->rtv_stride),z=cpu(d->dsv_heap.Get(),targets+d->swap_index,d->dsv_stride);
    d->cmd->OMSetRenderTargets(1,&r,FALSE,&z);d->cmd->ClearRenderTargetView(r,desc->clear_color,0,nullptr);d->cmd->ClearDepthStencilView(z,D3D12_CLEAR_FLAG_DEPTH,1,0,0,nullptr);
    D3D12_VIEWPORT v{0,0,(float)d->swap_width,(float)d->swap_height,0,1};D3D12_RECT sc{0,0,(LONG)d->swap_width,(LONG)d->swap_height};d->cmd->RSSetViewports(1,&v);d->cmd->RSSetScissorRects(1,&sc);
    d->swap_active=true;d->swap_used=true;d->active_target=nullptr;d->active_pipeline=nullptr;d->pushed=false;return RHI_OK;
}
static rhi_result_t end_swap_pass(void*s){
    auto*d=static_cast<Device*>(s);if(!d->swap_active)return RHI_ERROR_INVALID_STATE;
    transition(d,d->swap_image[d->swap_index].color.Get(),D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_PRESENT);d->swap_active=false;d->active_pipeline=nullptr;return RHI_OK;
}
static bool dxil(const rhi_shader_desc_t&s){return s.backend_data&&s.backend_data_size>=32&&!(s.backend_data_size&3u)&&memcmp(s.backend_data,"DXBC",4)==0;}
/* SHADER_SAMPLE is filtered sampling support (SHADER_LOAD alone is
 * insufficient); a single-mip typed R8 texture supports the copy path through
 * GetCopyableFootprints just like the existing native color formats. */
static bool r8_format_supported(D3D12_FORMAT_SUPPORT1 flags,bool blend=false){
    const UINT required=D3D12_FORMAT_SUPPORT1_TEXTURE2D|D3D12_FORMAT_SUPPORT1_RENDER_TARGET|
        D3D12_FORMAT_SUPPORT1_SHADER_LOAD|D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE|
        (blend?static_cast<UINT>(D3D12_FORMAT_SUPPORT1_BLENDABLE):0u);
    return (static_cast<UINT>(flags)&required)==required;
}
static bool supports_r8_target(const Device*d,bool blend=false){
    D3D12_FEATURE_DATA_FORMAT_SUPPORT support{};
    support.Format=DXGI_FORMAT_R8_UNORM;
    return SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&support,sizeof support))&&
        r8_format_supported(support.Support1,blend);
}
/* The existing sampled-depth image is R32_TYPELESS, with a D32 DSV and
 * R32_FLOAT SRV. Require the actual selected adapter's three view/resource
 * formats. Shader-load is required; filtered sample is also supported. */
static bool d32_formats_supported(D3D12_FORMAT_SUPPORT1 resource,D3D12_FORMAT_SUPPORT1 dsv,D3D12_FORMAT_SUPPORT1 srv){
    const UINT texture=D3D12_FORMAT_SUPPORT1_TEXTURE2D;
    const UINT depth=texture|D3D12_FORMAT_SUPPORT1_DEPTH_STENCIL;
    const UINT sample=texture|D3D12_FORMAT_SUPPORT1_SHADER_LOAD|D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE;
    return (static_cast<UINT>(resource)&texture)==texture&&(static_cast<UINT>(dsv)&depth)==depth&&
        (static_cast<UINT>(srv)&sample)==sample;
}
static bool supports_sampled_d32(const Device*d){
    D3D12_FEATURE_DATA_FORMAT_SUPPORT resource{},dsv{},srv{};
    resource.Format=DXGI_FORMAT_R32_TYPELESS;dsv.Format=depth_format;srv.Format=DXGI_FORMAT_R32_FLOAT;
    return SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&resource,sizeof resource))&&
        SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&dsv,sizeof dsv))&&
        SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&srv,sizeof srv))&&
        d32_formats_supported(resource.Support1,dsv.Support1,srv.Support1);
}
static uint32_t query_target_caps(const Device*d){
    uint32_t caps=0;
    if(supports_r8_target(d))caps|=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_LOAD_PRESERVE;
    if(supports_sampled_d32(d))caps|=RHI_TARGET_CAP_DEPTH_ONLY_D32|RHI_TARGET_CAP_LOAD_PRESERVE;
    return caps;
}
static D3D12_COMPARISON_FUNC comparison(uint32_t x){constexpr D3D12_COMPARISON_FUNC t[]={D3D12_COMPARISON_FUNC_ALWAYS,D3D12_COMPARISON_FUNC_LESS,D3D12_COMPARISON_FUNC_LESS_EQUAL,D3D12_COMPARISON_FUNC_EQUAL,D3D12_COMPARISON_FUNC_GREATER,D3D12_COMPARISON_FUNC_GREATER_EQUAL,D3D12_COMPARISON_FUNC_NOT_EQUAL,D3D12_COMPARISON_FUNC_ALWAYS};return t[x];}
static rhi_result_t make_pipeline(void*s,const rhi_pipeline_desc_t*p,const rhi_raster_state_t*r,uint32_t f,rhi_pipeline_t*out){
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;if(!dxil(p->vertex)||!dxil(p->fragment))return RHI_ERROR_UNSUPPORTED;
    const bool depth_only=f==RHI_TARGET_FORMAT_DEPTH_ONLY_D32;
    auto format=target_format(f);if((format==DXGI_FORMAT_UNKNOWN&&!depth_only)||r->depth_compare>RHI_DEPTH_ALWAYS||r->blend_mode>RHI_BLEND_ADDITIVE||r->cull_mode>RHI_CULL_FRONT||r->front_face>RHI_FRONT_CW)return RHI_ERROR_INVALID_ARGUMENT;
    if(depth_only){
        if(r->depth_compare==RHI_DEPTH_OFF||r->blend_mode!=RHI_BLEND_OPAQUE)return RHI_ERROR_INVALID_ARGUMENT;
        if(!(d->target_caps&RHI_TARGET_CAP_DEPTH_ONLY_D32))return RHI_ERROR_UNSUPPORTED;
    }
    if(format==DXGI_FORMAT_R8_UNORM){
        if(r->depth_compare!=RHI_DEPTH_OFF||r->depth_write)return RHI_ERROR_INVALID_ARGUMENT;
        if(!supports_r8_target(d,r->blend_mode!=RHI_BLEND_OPAQUE))return RHI_ERROR_UNSUPPORTED;
    }
    for(UINT i=0;i<p->auto_bind_count;++i)if(p->auto_bind[i].resource_type>RHI_RESOURCE_SAMPLER)return RHI_ERROR_UNSUPPORTED;
    unsigned i=vacant(d->pipeline);if(i==UINT_MAX){
        if(!d->pending_count)return RHI_ERROR_LIMIT;
        auto rc=drain_pending(d);
        if(rc)return rc;
        return make_pipeline(s,p,r,f,out);
    }
    Pipeline value;value.generation=d->pipeline[i].generation;value.push_size=p->push_size;value.format=format;value.depth_only=depth_only;value.binding_count=p->auto_bind_count;for(UINT j=0;j<value.binding_count;++j)value.bindings[j]=p->auto_bind[j];
    D3D12_DESCRIPTOR_RANGE1 range[3]{};
    range[0].RangeType=range[1].RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_SRV;range[0].NumDescriptors=buffers;range[0].RegisterSpace=1;range[1].NumDescriptors=textures;range[1].RegisterSpace=2;
    range[2].RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER;range[2].NumDescriptors=samplers;range[2].RegisterSpace=3;
    for(auto&x:range)x.Flags=D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE;
    D3D12_ROOT_PARAMETER1 params[4]{};UINT n=0;
    if(p->push_size){value.constant_root=n;params[n].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;params[n].Constants={0,0,p->push_size/4};params[n++].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;}
    value.buffer_root=n;value.texture_root=n+1;value.sampler_root=n+2;for(auto&x:range){params[n].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;params[n].DescriptorTable={1,&x};params[n++].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;}
    D3D12_VERSIONED_ROOT_SIGNATURE_DESC rs{};rs.Version=D3D_ROOT_SIGNATURE_VERSION_1_1;rs.Desc_1_1.NumParameters=n;rs.Desc_1_1.pParameters=params;ComPtr<ID3DBlob> blob,err;
    HRESULT h=D3D12SerializeVersionedRootSignature(&rs,&blob,&err);if(FAILED(h))return error(d,h,"serialize root");
    if(FAILED(h=d->device->CreateRootSignature(0,blob->GetBufferPointer(),blob->GetBufferSize(),IID_PPV_ARGS(&value.root))))return error(d,h,"root");
    D3D12_GRAPHICS_PIPELINE_STATE_DESC ps{};ps.pRootSignature=value.root.Get();ps.VS={p->vertex.backend_data,p->vertex.backend_data_size};ps.PS={p->fragment.backend_data,p->fragment.backend_data_size};auto&blend=ps.BlendState.RenderTarget[0];blend.RenderTargetWriteMask=depth_only?0:format==DXGI_FORMAT_R8_UNORM?D3D12_COLOR_WRITE_ENABLE_RED:D3D12_COLOR_WRITE_ENABLE_ALL;blend.BlendEnable=r->blend_mode!=RHI_BLEND_OPAQUE;blend.SrcBlend=(r->blend_mode==RHI_BLEND_STRAIGHT||r->blend_mode==RHI_BLEND_ADDITIVE)?D3D12_BLEND_SRC_ALPHA:D3D12_BLEND_ONE;blend.DestBlend=r->blend_mode==RHI_BLEND_ADDITIVE?D3D12_BLEND_ONE:D3D12_BLEND_INV_SRC_ALPHA;blend.BlendOp=D3D12_BLEND_OP_ADD;blend.SrcBlendAlpha=D3D12_BLEND_ONE;blend.DestBlendAlpha=r->blend_mode==RHI_BLEND_ADDITIVE?D3D12_BLEND_ONE:D3D12_BLEND_INV_SRC_ALPHA;blend.BlendOpAlpha=D3D12_BLEND_OP_ADD;
    ps.RasterizerState.FillMode=D3D12_FILL_MODE_SOLID;ps.RasterizerState.CullMode=r->cull_mode==RHI_CULL_NONE?D3D12_CULL_MODE_NONE:r->cull_mode==RHI_CULL_BACK?D3D12_CULL_MODE_BACK:D3D12_CULL_MODE_FRONT;ps.RasterizerState.FrontCounterClockwise=r->front_face==RHI_FRONT_CCW;ps.RasterizerState.DepthClipEnable=TRUE;
    ps.DepthStencilState.DepthEnable=r->depth_compare!=RHI_DEPTH_OFF;ps.DepthStencilState.DepthWriteMask=r->depth_write?D3D12_DEPTH_WRITE_MASK_ALL:D3D12_DEPTH_WRITE_MASK_ZERO;ps.DepthStencilState.DepthFunc=comparison(r->depth_compare);ps.DepthStencilState.StencilEnable=FALSE;ps.DSVFormat=format==DXGI_FORMAT_R8_UNORM?DXGI_FORMAT_UNKNOWN:depth_format;
    ps.SampleMask=UINT_MAX;ps.PrimitiveTopologyType=D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;ps.NumRenderTargets=depth_only?0u:1u;ps.RTVFormats[0]=format;ps.SampleDesc.Count=1;
    if(FAILED(h=d->device->CreateGraphicsPipelineState(&ps,IID_PPV_ARGS(&value.state))))return error(d,h,"pipeline");
    value.live=true;d->pipeline[i]=std::move(value);*out=handle(pipeline_kind,i,d->pipeline[i].generation);return RHI_OK;
}
static rhi_result_t create_pipeline(void*s,const rhi_pipeline_desc_t*p,rhi_pipeline_t*out){rhi_raster_state_t r{(uint32_t)(p->depth_test?RHI_DEPTH_LESS:RHI_DEPTH_OFF),(uint32_t)(p->depth_test!=0),(uint32_t)(p->alpha_blend?RHI_BLEND_STRAIGHT:RHI_BLEND_OPAQUE),RHI_CULL_NONE,RHI_FRONT_CCW};return make_pipeline(s,p,&r,static_cast<Device*>(s)->hwnd?RHI_TARGET_FORMAT_RGBA8_SRGB:RHI_TARGET_FORMAT_RGBA8_UNORM,out);}
static rhi_result_t create_raster(void*s,const rhi_pipeline_desc_t*p,const rhi_raster_state_t*r,rhi_pipeline_t*out){return make_pipeline(s,p,r,static_cast<Device*>(s)->hwnd?RHI_TARGET_FORMAT_RGBA8_SRGB:RHI_TARGET_FORMAT_RGBA8_UNORM,out);}
static rhi_result_t destroy_pipeline(void*s,rhi_pipeline_t h){auto*d=static_cast<Device*>(s);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;auto*p=find(d->pipeline,pipeline_kind,h);if(!p)return RHI_ERROR_INVALID_HANDLE;defer(d,*p);return RHI_OK;}
static rhi_result_t create_target_common(void*s,const rhi_target_desc_t*desc,rhi_target_t*out,rhi_texture_t*tex,rhi_texture_t*depth_tex){
    auto*d=static_cast<Device*>(s);if(d->failed)return RHI_ERROR_BACKEND;auto fmt=target_format(desc->color_format);if(fmt==DXGI_FORMAT_UNKNOWN||desc->width>16384||desc->height>16384)return RHI_ERROR_LIMIT;
    if(fmt==DXGI_FORMAT_R8_UNORM){
        if(depth_tex)return RHI_ERROR_INVALID_ARGUMENT;
        if(!supports_r8_target(d))return RHI_ERROR_UNSUPPORTED;
    }
    unsigned i=vacant(d->target),t=desc->sampled?vacant(d->texture):UINT_MAX,dt=UINT_MAX;
    if(depth_tex){for(unsigned j=0;j<textures;++j)if(j!=t&&!d->texture[j].live&&d->texture[j].generation<=generation_max){dt=j;break;}}
    if(i==UINT_MAX||(desc->sampled&&t==UINT_MAX)||(depth_tex&&dt==UINT_MAX)){
        if(!d->pending_count)return RHI_ERROR_LIMIT;
        auto rc=drain_pending(d);
        if(rc)return rc;
        return create_target_common(s,desc,out,tex,depth_tex);
    }

    Target x;x.generation=d->target[i].generation;x.format=fmt;x.width=desc->width;x.height=desc->height;x.sampled=desc->sampled!=0;x.slot=t;x.depth_slot=dt;
    auto hp=heap(D3D12_HEAP_TYPE_DEFAULT);auto color=image(x.width,x.height,fmt,D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    HRESULT h=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&color,D3D12_RESOURCE_STATE_RENDER_TARGET,nullptr,IID_PPV_ARGS(&x.color));if(FAILED(h))return error(d,h,"target color");
    if(fmt!=DXGI_FORMAT_R8_UNORM){
        auto depth=image(x.width,x.height,depth_tex?DXGI_FORMAT_R32_TYPELESS:depth_format,D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        if(FAILED(h=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&depth,D3D12_RESOURCE_STATE_DEPTH_WRITE,nullptr,IID_PPV_ARGS(&x.depth))))return error(d,h,"target depth");
    }
    d->device->CreateRenderTargetView(x.color.Get(),nullptr,cpu(d->rtv_heap.Get(),i,d->rtv_stride));
    if(x.depth){D3D12_DEPTH_STENCIL_VIEW_DESC dsv{};dsv.Format=depth_format;dsv.ViewDimension=D3D12_DSV_DIMENSION_TEXTURE2D;d->device->CreateDepthStencilView(x.depth.Get(),&dsv,cpu(d->dsv_heap.Get(),i,d->dsv_stride));}
    if(x.sampled){D3D12_SHADER_RESOURCE_VIEW_DESC v{};v.Format=fmt;v.ViewDimension=D3D12_SRV_DIMENSION_TEXTURE2D;v.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;v.Texture2D.MipLevels=1;d->device->CreateShaderResourceView(x.color.Get(),&v,cpu(d->resource_heap.Get(),buffers+t,d->resource_stride));auto&tx=d->texture[t];tx.image=x.color;tx.live=true;tx.owner=i;*tex=handle(texture_kind,t,tx.generation);}
    if(depth_tex){D3D12_SHADER_RESOURCE_VIEW_DESC v{};v.Format=DXGI_FORMAT_R32_FLOAT;v.ViewDimension=D3D12_SRV_DIMENSION_TEXTURE2D;v.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;v.Texture2D.MipLevels=1;d->device->CreateShaderResourceView(x.depth.Get(),&v,cpu(d->resource_heap.Get(),buffers+dt,d->resource_stride));auto&tx=d->texture[dt];tx.image=x.depth;tx.live=true;tx.depth=true;tx.owner=i;*depth_tex=handle(texture_kind,dt,tx.generation);}
    x.live=true;d->target[i]=std::move(x);*out=handle(target_kind,i,d->target[i].generation);return RHI_OK;
}
static rhi_result_t create_target(void*s,const rhi_target_desc_t*d,rhi_target_t*out,rhi_texture_t*c){return create_target_common(s,d,out,c,nullptr);}
static rhi_result_t create_target_depth(void*s,const rhi_target_desc_t*d,rhi_target_t*out,rhi_texture_t*c,rhi_texture_t*z){return create_target_common(s,d,out,c,z);}
static rhi_texture_t target_texture(const void*s,rhi_target_t h){auto*d=const_cast<Device*>(static_cast<const Device*>(s));auto*t=find(d->target,target_kind,h);return t&&t->sampled?handle(texture_kind,t->slot,d->texture[t->slot].generation):0;}
static rhi_result_t destroy_target(void*s,rhi_target_t h){auto*d=static_cast<Device*>(s);if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;auto*t=find(d->target,target_kind,h);if(!t)return RHI_ERROR_INVALID_HANDLE;if(t->sampled)defer(d,d->texture[t->slot]);if(t->depth_slot!=UINT_MAX)defer(d,d->texture[t->depth_slot]);defer(d,*t);return RHI_OK;}
static rhi_result_t begin_recording(Device*d,bool frame){
    if(d->failed)return RHI_ERROR_BACKEND;
    if(!d->graphics.can_submit())return RHI_ERROR_LIMIT;
    if(frame&&d->hwnd){auto rc=ensure_swap(d);if(rc)return rc;d->swap_index=d->swap->GetCurrentBackBufferIndex();if(d->swap_index>=swap_images)return RHI_ERROR_BACKEND;if((rc=wait(d,d->swap_image[d->swap_index].fence)))return rc;}
    auto&f=d->frame[d->current];auto rc=wait(d,f.fence);if(rc)return rc;
    if(d->pending_count)collect(d,f.fence);
    if(f.timed&&d->timestamp_hz){void*raw=nullptr;D3D12_RANGE read{sizeof(UINT64)*2*d->current,sizeof(UINT64)*2*(d->current+1u)};if(SUCCEEDED(d->timestamp_readback->Map(0,&read,&raw))){auto*ticks=static_cast<UINT64*>(raw)+2*d->current;d->gpu_ns=ticks[1]>=ticks[0]?(UINT64)((double)(ticks[1]-ticks[0])*1e9/(double)d->timestamp_hz):0;D3D12_RANGE empty{};d->timestamp_readback->Unmap(0,&empty);}f.timed=false;}
    f.updates.used = 0; // wait(d, f.fence) completed above
    d->resident_cursor=0;
    f.staging.clear();f.transfer={};unsigned first=persistent_buffers+d->current*transient_buffers;for(unsigned i=first;i<first+transient_buffers;++i){if(d->buffer_slot[i].live)retire(d->buffer_slot[i]);}HRESULT h=f.allocator->Reset();if(FAILED(h)){d->failed=true;return error(d,h,"allocator reset");}if(FAILED(h=d->cmd->Reset(f.allocator.Get(),nullptr))){d->failed=true;return error(d,h,"list reset");}d->recording=true;d->swap_active=false;d->swap_used=false;d->active_target=nullptr;d->active_pipeline=nullptr;d->pushed=false;ID3D12DescriptorHeap*hs[]={d->resource_heap.Get(),d->sampler_heap.Get()};d->cmd->SetDescriptorHeaps(2,hs);
    if(frame){
        if(d->compact_epoch==UINT64_MAX)d->compact_epoch_exhausted=true;
        else ++d->compact_epoch;
    }
    d->record_timing=frame&&d->timestamp_hz;if(d->record_timing)d->cmd->EndQuery(d->timestamp_heap.Get(),D3D12_QUERY_TYPE_TIMESTAMP,2*d->current);
    return RHI_OK;
}
static rhi_result_t begin_frame(void*s){return begin_recording(static_cast<Device*>(s),true);}
static rhi_result_t begin_target_common(void*s,rhi_target_t h,const float clear[4],const rhi_target_pass_desc_t*pass){
    auto*d=static_cast<Device*>(s);auto*t=find(d->target,target_kind,h);if(!t)return RHI_ERROR_INVALID_HANDLE;
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    if(!clear)return RHI_ERROR_INVALID_ARGUMENT;
    if(!d->recording||d->active_target||d->swap_active)return RHI_ERROR_INVALID_STATE;
    const uint32_t color_op=pass?pass->color_op:RHI_ATTACHMENT_CLEAR;
    const uint32_t depth_op=pass?pass->depth_op:t->depth?RHI_ATTACHMENT_CLEAR:RHI_ATTACHMENT_OMIT;
    const bool use_color=color_op!=RHI_ATTACHMENT_OMIT,use_depth=depth_op!=RHI_ATTACHMENT_OMIT;
    if(pass){
        if(color_op>RHI_ATTACHMENT_LOAD||depth_op>RHI_ATTACHMENT_LOAD||(!use_color&&!use_depth))return RHI_ERROR_INVALID_ARGUMENT;
        if(color_op==RHI_ATTACHMENT_CLEAR)for(unsigned i=0;i<4;++i)
            if(!(clear[i]>=0.0f&&clear[i]<=1.0f))return RHI_ERROR_INVALID_ARGUMENT;
        if(depth_op==RHI_ATTACHMENT_CLEAR&&!(pass->depth_clear>=0.0f&&pass->depth_clear<=1.0f))return RHI_ERROR_INVALID_ARGUMENT;
        if(t->format==DXGI_FORMAT_R8_UNORM){
            if(use_depth||!use_color)return RHI_ERROR_INVALID_ARGUMENT;
            const uint32_t needed=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_LOAD_PRESERVE;
            if((d->target_caps&needed)!=needed)return RHI_ERROR_UNSUPPORTED;
        }else{
            if(!use_depth)return RHI_ERROR_INVALID_ARGUMENT;
            const uint32_t needed=RHI_TARGET_CAP_DEPTH_ONLY_D32|
                (use_color||depth_op==RHI_ATTACHMENT_LOAD?RHI_TARGET_CAP_LOAD_PRESERVE:0u);
            if((d->target_caps&needed)!=needed||t->depth_slot==UINT_MAX||!t->depth||
               t->depth->GetDesc().Format!=DXGI_FORMAT_R32_TYPELESS)return RHI_ERROR_UNSUPPORTED;
        }
        if((color_op==RHI_ATTACHMENT_LOAD&&!t->color_written)||(depth_op==RHI_ATTACHMENT_LOAD&&!t->depth_written))
            return RHI_ERROR_INVALID_STATE;
    }
    unsigned i=h&RHI_HANDLE_SLOT_MASK;
    if(use_color){transition(d,t->color.Get(),t->color_state,D3D12_RESOURCE_STATE_RENDER_TARGET);t->color_state=D3D12_RESOURCE_STATE_RENDER_TARGET;}
    if(use_depth){transition(d,t->depth.Get(),t->depth_state,D3D12_RESOURCE_STATE_DEPTH_WRITE);t->depth_state=D3D12_RESOURCE_STATE_DEPTH_WRITE;}
    auto r=cpu(d->rtv_heap.Get(),i,d->rtv_stride),z=cpu(d->dsv_heap.Get(),i,d->dsv_stride);
    d->cmd->OMSetRenderTargets(use_color?1u:0u,use_color?&r:nullptr,FALSE,use_depth?&z:nullptr);
    if(color_op==RHI_ATTACHMENT_CLEAR)d->cmd->ClearRenderTargetView(r,clear,0,nullptr);
    if(depth_op==RHI_ATTACHMENT_CLEAR)d->cmd->ClearDepthStencilView(z,D3D12_CLEAR_FLAG_DEPTH,pass?pass->depth_clear:1.0f,0,0,nullptr);
    D3D12_VIEWPORT v{0,0,(float)t->width,(float)t->height,0,1};D3D12_RECT sc{0,0,(LONG)t->width,(LONG)t->height};
    d->cmd->RSSetViewports(1,&v);d->cmd->RSSetScissorRects(1,&sc);d->active_target=t;d->active_color=use_color;d->active_depth=use_depth;
    d->active_pipeline=nullptr;d->pushed=false;return RHI_OK;
}
static rhi_result_t begin_target(void*s,rhi_target_t h,const float clear[4]){return begin_target_common(s,h,clear,nullptr);}
static rhi_result_t begin_target_pass(void*s,rhi_target_t h,const rhi_target_pass_desc_t*pass){return pass?begin_target_common(s,h,pass->color_clear,pass):RHI_ERROR_INVALID_ARGUMENT;}
static rhi_result_t end_target(void*s){
    auto*d=static_cast<Device*>(s);auto*t=d->active_target;if(!t)return RHI_ERROR_INVALID_STATE;
    if(d->failed||d->graphics.unfenced)return RHI_ERROR_BACKEND;
    const auto next=D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    if(d->active_color){if(t->sampled){transition(d,t->color.Get(),t->color_state,next);t->color_state=next;}t->color_written=true;}
    if(d->active_depth){if(t->depth_slot!=UINT_MAX){transition(d,t->depth.Get(),t->depth_state,next);t->depth_state=next;t->depth_written=true;}}
    d->active_target=nullptr;d->active_color=d->active_depth=false;d->active_pipeline=nullptr;return RHI_OK;
}
static rhi_result_t set_pipeline(void*s,rhi_pipeline_t h){auto*d=static_cast<Device*>(s);auto*p=find(d->pipeline,pipeline_kind,h);if(!p)return RHI_ERROR_INVALID_HANDLE;if(!d->active_target&&!d->swap_active)return RHI_ERROR_INVALID_STATE;
    const bool depth_only=d->active_target&&!d->active_color;
    if(p->depth_only!=depth_only||(!depth_only&&p->format!=(d->swap_active?swap_format:d->active_target->format)))return RHI_ERROR_INVALID_STATE;
    d->pushed=p->push_size==0;
    if(d->active_pipeline==p)return RHI_OK;
    d->cmd->SetGraphicsRootSignature(p->root.Get());auto base=d->resource_heap->GetGPUDescriptorHandleForHeapStart();d->cmd->SetGraphicsRootDescriptorTable(p->buffer_root,base);base.ptr+=(UINT64)buffers*d->resource_stride;d->cmd->SetGraphicsRootDescriptorTable(p->texture_root,base);d->cmd->SetGraphicsRootDescriptorTable(p->sampler_root,d->sampler_heap->GetGPUDescriptorHandleForHeapStart());d->cmd->SetPipelineState(p->state.Get());d->cmd->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);d->active_pipeline=p;return RHI_OK;}
static rhi_result_t push(void*s,const void*data,uint32_t size){auto*d=static_cast<Device*>(s);auto*p=d->active_pipeline;if(!p||size!=p->push_size)return RHI_ERROR_INVALID_ARGUMENT;std::array<UINT,RHI_MAX_PUSH_CONSTANTS/4> value{};memcpy(value.data(),data,size);for(UINT i=0;i<p->binding_count;++i){auto b=p->bindings[i];uint32_t h=value[b.push_offset/4];if(b.resource_type==RHI_RESOURCE_BUFFER){auto*buf=find(d->buffer_slot,buffer_kind,h);if(!buf)return RHI_ERROR_INVALID_HANDLE;if(buf->transient){unsigned slot=h&RHI_HANDLE_SLOT_MASK,first=persistent_buffers+d->current*transient_buffers;if(slot<first||slot>=first+transient_buffers)return RHI_ERROR_INVALID_HANDLE;}}else if(b.resource_type==RHI_RESOURCE_SAMPLER){if(!find(d->sampler,sampler_kind,h))return RHI_ERROR_INVALID_HANDLE;}else{auto*t=find(d->texture,texture_kind,h);if(!t)return RHI_ERROR_INVALID_HANDLE;if(t->owner!=UINT_MAX&&(&d->target[t->owner]==d->active_target||(t->depth?(!d->target[t->owner].depth_written||d->target[t->owner].depth_state==D3D12_RESOURCE_STATE_DEPTH_WRITE):(!d->target[t->owner].color_written||d->target[t->owner].color_state==D3D12_RESOURCE_STATE_RENDER_TARGET))))return RHI_ERROR_INVALID_STATE;}}if(size)d->cmd->SetGraphicsRoot32BitConstants(p->constant_root,size/4,value.data(),0);d->push=value;d->pushed=true;return RHI_OK;}
static rhi_result_t draw(void*s,uint32_t n,uint32_t first){auto*d=static_cast<Device*>(s);if(!d->active_pipeline||!d->pushed)return RHI_ERROR_INVALID_STATE;d->cmd->DrawInstanced(n,1,first,0);return RHI_OK;}
static rhi_result_t draw_indexed(void*s,rhi_buffer_t h,uint32_t n,uint32_t first,int32_t base,uint32_t instances,uint32_t first_instance){
    auto*d=static_cast<Device*>(s);if(!d->active_pipeline||!d->pushed)return RHI_ERROR_INVALID_STATE;auto*b=find(d->buffer_slot,buffer_kind,h);if(!b)return RHI_ERROR_INVALID_HANDLE;
    if(b->transient){unsigned slot=h&RHI_HANDLE_SLOT_MASK,start=persistent_buffers+d->current*transient_buffers;if(slot<start||slot>=start+transient_buffers)return RHI_ERROR_INVALID_HANDLE;}
    if(first>b->size/4||n>b->size/4-first||b->size>UINT_MAX)return RHI_ERROR_INVALID_ARGUMENT;D3D12_INDEX_BUFFER_VIEW v{b->data->GetGPUVirtualAddress()+b->offset,(UINT)b->size,DXGI_FORMAT_R32_UINT};d->cmd->IASetIndexBuffer(&v);d->cmd->DrawIndexedInstanced(n,instances,first,base,first_instance);return RHI_OK;
}
static rhi_result_t end_frame(void*s){
    auto*d=static_cast<Device*>(s);auto&f=d->frame[d->current];
    if(d->record_timing){d->cmd->EndQuery(d->timestamp_heap.Get(),D3D12_QUERY_TYPE_TIMESTAMP,2*d->current+1);d->cmd->ResolveQueryData(d->timestamp_heap.Get(),D3D12_QUERY_TYPE_TIMESTAMP,2*d->current,2,d->timestamp_readback.Get(),sizeof(UINT64)*2*d->current);}
    HRESULT h=d->cmd->Close();d->recording=false;if(FAILED(h)){d->failed=true;return error(d,h,"close frame");}
    GraphicsQueueOps ops{d};
    if(!hue_frame::submit(d->graphics,ops)){d->failed=true;return RHI_ERROR_BACKEND;}
    f.fence=d->graphics.accepted;
    f.timed=d->record_timing;d->record_timing=false;if(d->swap_used)d->swap_image[d->swap_index].fence=f.fence;d->current=(d->current+1)%frames;
    if(FAILED(ops.present)){d->failed=true;return error(d,ops.present,"Present");}return RHI_OK;
}
static rhi_result_t readback(void*s,rhi_target_t h,rhi_target_readback_desc_t*r){auto*d=static_cast<Device*>(s);auto*t=find(d->target,target_kind,h);if(!t)return RHI_ERROR_INVALID_HANDLE;const bool r8=t->format==DXGI_FORMAT_R8_UNORM;UINT bpp=r8?1:t->format==DXGI_FORMAT_R16G16B16A16_FLOAT?8:4;
    if(!t->color_written)return RHI_ERROR_INVALID_STATE;
    if(r8){
        if(r->row_pitch<t->width || (size_t)r->row_pitch>SIZE_MAX/t->height)return RHI_ERROR_INVALID_ARGUMENT;
        const size_t required=(size_t)r->row_pitch*t->height;
        if(required>r->size||required>RHI_TARGET_MAX_READBACK_BYTES)return RHI_ERROR_LIMIT;
    }else if(r->row_pitch<t->width*bpp||r->size<(size_t)(t->height-1)*r->row_pitch+t->width*bpp)return RHI_ERROR_INVALID_ARGUMENT;auto rc=idle(d);if(rc)return rc;D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp{};UINT64 bytes=0;auto desc=t->color->GetDesc();d->device->GetCopyableFootprints(&desc,0,1,0,&fp,nullptr,nullptr,&bytes);auto hp=heap(D3D12_HEAP_TYPE_READBACK);auto bd=buffer(bytes);ComPtr<ID3D12Resource> read;HRESULT hr=d->device->CreateCommittedResource(&hp,D3D12_HEAP_FLAG_NONE,&bd,D3D12_RESOURCE_STATE_COPY_DEST,nullptr,IID_PPV_ARGS(&read));if(FAILED(hr))return error(d,hr,"readback buffer");if((rc=begin_recording(d,false)))return rc;auto&owned=d->frame[d->current].transfer;owned[0]=read;auto old=t->color_state;transition(d,t->color.Get(),old,D3D12_RESOURCE_STATE_COPY_SOURCE);D3D12_TEXTURE_COPY_LOCATION dst{};dst.pResource=read.Get();dst.Type=D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;dst.PlacedFootprint=fp;D3D12_TEXTURE_COPY_LOCATION src{};src.pResource=t->color.Get();src.Type=D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;d->cmd->CopyTextureRegion(&dst,0,0,0,&src,nullptr);transition(d,t->color.Get(),D3D12_RESOURCE_STATE_COPY_SOURCE,old);if((rc=end_frame(d))||(rc=idle(d)))return rc;owned={};void*data=nullptr;D3D12_RANGE range{0,(SIZE_T)bytes};if(FAILED(hr=read->Map(0,&range,&data)))return error(d,hr,"map readback");for(UINT y=0;y<t->height;++y)memcpy(static_cast<char*>(r->pixels)+(size_t)y*r->row_pitch,static_cast<char*>(data)+(size_t)y*fp.Footprint.RowPitch,t->width*bpp);D3D12_RANGE done{};read->Unmap(0,&done);return RHI_OK;}
static void caps(const void*s,rhi_capabilities_t*out){out->bindless=1;out->compute=!compute_quarantined.load(std::memory_order_acquire);out->max_workgroup_size=out->compute?compute_width:0;out->max_workgroups=out->compute?compute_groups:0;out->timestamps=static_cast<const Device*>(s)->timestamp_hz!=0;out->max_texture_size=16384;out->max_buffers=persistent_buffers;out->max_textures=textures;out->max_samplers=samplers;out->max_pipelines=pipelines;out->max_frame_uploads=transient_buffers;out->rgba8_srgb=1;}
static void stats(const void*s,rhi_stats_t*out){out->gpu_ns=static_cast<const Device*>(s)->gpu_ns;}
#include "rhi_d3d12_resident.h"
#include "rhi_d3d12_compaction.h"
static uint32_t target_capabilities(const void*s){
    auto*d=static_cast<const Device*>(s);return d?d->target_caps:0u;
}
static uint32_t target_format_query(const void*s,rhi_target_t h){
    auto*d=const_cast<Device*>(static_cast<const Device*>(s));auto*t=find(d->target,target_kind,h);
    if(!t)return UINT32_MAX;
    switch(t->format){
    case DXGI_FORMAT_R8_UNORM:return RHI_TARGET_FORMAT_R8_UNORM;
    case DXGI_FORMAT_R8G8B8A8_UNORM:return RHI_TARGET_FORMAT_RGBA8_UNORM;
    case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:return RHI_TARGET_FORMAT_RGBA8_SRGB;
    case DXGI_FORMAT_R16G16B16A16_FLOAT:return RHI_TARGET_FORMAT_RGBA16_FLOAT;
    default:return UINT32_MAX;
    }
}
static const rhi_target_backend_t target_ops={RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION,create_target,destroy_target,begin_target,end_target,readback,target_texture,create_target_depth,target_capabilities,target_format_query,begin_target_pass};
static const rhi_backend_ext_t ops=[](){rhi_backend_ext_t x{};x.core={RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION,init,shutdown,bindless,create_buffer,create_texture,create_sampler,create_pipeline,destroy_buffer,destroy_texture,destroy_sampler,destroy_pipeline,upload_buffer,begin_frame,begin_swap_pass,set_pipeline,push,draw,end_swap_pass,end_frame};x.targets=&target_ops;x.texture_chain=texture_chain;x.capabilities=caps;x.stats=stats;x.compute_create=compute_create;x.compute_run=compute_run;x.compute_destroy=compute_destroy;x.draw_indexed=draw_indexed;x.update_buffer=update_buffer;x.create_raster_pipeline=create_raster;x.create_target_raster_pipeline=make_pipeline;x.cache_identity=cache_identity;x.resident_compute=&resident_ops;x.compacted_draw=&compacted_ops;return x;}();
}
extern "C" const rhi_backend_t*rhi_d3d12_backend(void){return &ops.core;}
