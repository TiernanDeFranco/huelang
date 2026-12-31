/* Real D3D12 provider observer, all intercepted commands still execute. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_6.h>
#if __has_include(<dxcore_interface.h>)
#include <dxcore_interface.h>
#endif
#include <wrl/client.h>
#include <cstdlib>
static unsigned image_creates,depth_creates,draw_calls,host_ops,r8_passes,expect_pass,clear_depth,ds_views,r8_pipelines,r8_srvs;
static const D3D12_RESOURCE_DESC* spy_resource(const D3D12_RESOURCE_DESC*d){
    if(d->Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D){
        ++image_creates;
        if(d->Flags&D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)++depth_creates;
    }
    return d;
}
static const D3D12_GRAPHICS_PIPELINE_STATE_DESC* spy_pipeline(const D3D12_GRAPHICS_PIPELINE_STATE_DESC*p){
    if(p->RTVFormats[0]==DXGI_FORMAT_R8_UNORM){
        if(p->NumRenderTargets!=1||p->DSVFormat!=DXGI_FORMAT_UNKNOWN||p->DepthStencilState.DepthEnable||
           p->DepthStencilState.DepthWriteMask!=D3D12_DEPTH_WRITE_MASK_ZERO||
           p->BlendState.RenderTarget[0].RenderTargetWriteMask!=D3D12_COLOR_WRITE_ENABLE_RED)std::abort();
        ++r8_pipelines;
    }
    return p;
}
static void spy_pass(UINT n,const D3D12_CPU_DESCRIPTOR_HANDLE*z){
    if(expect_pass){if(n!=1||z)std::abort();++r8_passes;}
}
static void spy_srv(ID3D12Resource*r,const D3D12_SHADER_RESOURCE_VIEW_DESC*d){
    if(r&&r->GetDesc().Format==DXGI_FORMAT_R8_UNORM){
        if(!d||d->Format!=DXGI_FORMAT_R8_UNORM||d->ViewDimension!=D3D12_SRV_DIMENSION_TEXTURE2D||
           d->Shader4ComponentMapping!=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING||d->Texture2D.MipLevels!=1)std::abort();
        ++r8_srvs;
    }
}
static UINT spy_map(UINT n){++host_ops;return n;}
static DWORD WINAPI spy_wait(HANDLE h,DWORD ms){++host_ops;return WaitForSingleObject(h,ms);}
#define Map(sub,...) Map(spy_map(sub),__VA_ARGS__)
#define CreateCommittedResource(h,fl,desc,...) CreateCommittedResource(h,fl,spy_resource(desc),__VA_ARGS__)
#define CreateGraphicsPipelineState(p,...) CreateGraphicsPipelineState(spy_pipeline(p),__VA_ARGS__)
#define OMSetRenderTargets(n,r,s,z) OMSetRenderTargets(n,r,s,z),spy_pass(n,z)
#define ClearDepthStencilView(...) ClearDepthStencilView(__VA_ARGS__),++clear_depth
#define CreateShaderResourceView(r,desc,to) CreateShaderResourceView(r,desc,to),spy_srv(r,desc)
#define CreateDepthStencilView(...) CreateDepthStencilView(__VA_ARGS__),++ds_views
#define DrawInstanced(...) DrawInstanced(__VA_ARGS__),++draw_calls
#define ExecuteCommandLists(...) ExecuteCommandLists(__VA_ARGS__),++host_ops
#define WaitForSingleObject spy_wait
#include "rhi_d3d12.cpp"
#undef Map
#undef CreateCommittedResource
#undef CreateGraphicsPipelineState
#undef OMSetRenderTargets
#undef ClearDepthStencilView
#undef CreateShaderResourceView
#undef CreateDepthStencilView
#undef DrawInstanced
#undef ExecuteCommandLists
#undef WaitForSingleObject
#define CHECK(x) do{if(!(x)){std::fprintf(stderr,"R8 D3D provider line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static Device*dev(rhi_t*r){return const_cast<Device*>(static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend())));}
extern "C" unsigned r8_test_images(){return image_creates;}
extern "C" unsigned r8_test_depth_images(){return depth_creates;}
extern "C" unsigned r8_test_draws(){return draw_calls;}
extern "C" unsigned r8_test_host_ops(){return host_ops;}
extern "C" unsigned r8_test_passes(){return r8_passes;}
static unsigned before_depth_clear;
extern "C" void r8_test_expect_pass(unsigned on){
    if(on)before_depth_clear=clear_depth;
    else if(clear_depth!=before_depth_clear)std::abort();
    expect_pass=on;
}
extern "C" int r8_test_target(rhi_t*r,rhi_target_t h,rhi_texture_t image,unsigned stored){
    auto*d=dev(r);auto*t=find(d->target,target_kind,h);auto*tex=find(d->texture,texture_kind,image);
    CHECK(t&&tex&&t->format==DXGI_FORMAT_R8_UNORM&&!t->depth&&t->depth_slot==UINT_MAX&&t->color&&
          t->sampled&&tex->owner==(h&RHI_HANDLE_SLOT_MASK)&&!tex->depth&&tex->image.Get()==t->color.Get());
    CHECK(t->color->GetDesc().Format==DXGI_FORMAT_R8_UNORM&&t->color->GetDesc().Width==5&&t->color->GetDesc().Height==3);
    CHECK(t->color_written==(stored!=0));
    const auto read=D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    CHECK(t->color_state==(stored?read:D3D12_RESOURCE_STATE_RENDER_TARGET));
    return 0;
}
extern "C" int r8_test_format_support(rhi_t*r){
    auto*d=dev(r);D3D12_FEATURE_DATA_FORMAT_SUPPORT data{};data.Format=DXGI_FORMAT_R8_UNORM;
    CHECK(SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&data,sizeof data)));
    CHECK(r8_format_supported(data.Support1));
    const D3D12_FORMAT_SUPPORT1 required[]={D3D12_FORMAT_SUPPORT1_TEXTURE2D,D3D12_FORMAT_SUPPORT1_RENDER_TARGET,
        D3D12_FORMAT_SUPPORT1_SHADER_LOAD,D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE};
    for(auto bit:required)CHECK(!r8_format_supported(static_cast<D3D12_FORMAT_SUPPORT1>(data.Support1&~bit)));
    const auto no_blend=static_cast<D3D12_FORMAT_SUPPORT1>(data.Support1&~D3D12_FORMAT_SUPPORT1_BLENDABLE);
    CHECK(r8_format_supported(no_blend)&&!r8_format_supported(no_blend,true));
    CHECK(r8_format_supported(data.Support1,true)==((data.Support1&D3D12_FORMAT_SUPPORT1_BLENDABLE)!=0));
    return 0;
}
extern "C" unsigned r8_test_blend_supported(rhi_t*r){return supports_r8_target(dev(r),true)?1u:0u;}
extern "C" int r8_test_info(rhi_t*r){
    auto*d=dev(r);CHECK(idle(d)==RHI_OK&&r8_pipelines==2u+r8_test_blend_supported(r)&&ds_views==1&&r8_srvs==2);
    ComPtr<ID3D12InfoQueue> info;CHECK(SUCCEEDED(d->device.As(&info))&&info);
    for(UINT64 i=0;i<info->GetNumStoredMessages();++i){
        SIZE_T size=0;CHECK(SUCCEEDED(info->GetMessage(i,nullptr,&size))&&size);
        std::vector<unsigned char> bytes(size);auto*m=reinterpret_cast<D3D12_MESSAGE*>(bytes.data());
        CHECK(SUCCEEDED(info->GetMessage(i,m,&size)));
        if(m->Severity==D3D12_MESSAGE_SEVERITY_ERROR||m->Severity==D3D12_MESSAGE_SEVERITY_CORRUPTION){
            std::fprintf(stderr,"D3D12 debug: %s\n",m->pDescription);return 1;
        }
    }
    return 0;
}
