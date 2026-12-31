/* Native D3D12 observer: all intercepted commands execute the actual operation. */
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
static unsigned images,depth_images,draws,host_ops,format_queries,depth_psos;
static unsigned active,expected_color,expected_depth,observed_passes,color_clears,depth_clears;
static unsigned depth_only_color_barriers,depth_load_barriers,color_load_barriers;
static unsigned depth_srvs,depth_dsvs;
static ID3D12Resource *expected_color_image,*expected_depth_image,*sampled_depth_srv,*sampled_depth_dsv;
static D3D12_CPU_DESCRIPTOR_HANDLE expected_dsv{};
static const D3D12_RESOURCE_DESC* spy_resource(const D3D12_RESOURCE_DESC*d){
    if(d->Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D){++images;if(d->Flags&D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)++depth_images;}
    return d;
}
static const D3D12_GRAPHICS_PIPELINE_STATE_DESC* spy_pipeline(const D3D12_GRAPHICS_PIPELINE_STATE_DESC*p){
    if(p->NumRenderTargets==0){
        if(p->RTVFormats[0]!=DXGI_FORMAT_UNKNOWN||p->DSVFormat!=DXGI_FORMAT_D32_FLOAT||!p->PS.pShaderBytecode||!p->PS.BytecodeLength||
           !p->DepthStencilState.DepthEnable||p->BlendState.RenderTarget[0].BlendEnable||p->BlendState.RenderTarget[0].RenderTargetWriteMask)std::abort();
        ++depth_psos;
    }
    return p;
}
static void spy_pass(UINT n,const D3D12_CPU_DESCRIPTOR_HANDLE*c,const D3D12_CPU_DESCRIPTOR_HANDLE*z){
    if(!active)return;
    if(n!=(expected_color?1u:0u)||!!c!=!!expected_color||!!z!=!!expected_depth||
       (z&&z->ptr!=expected_dsv.ptr))std::abort();
    ++observed_passes;
}
static void spy_color_clear(){if(active){if(expected_color!=1)std::abort();++color_clears;}}
static void spy_depth_clear(D3D12_CPU_DESCRIPTOR_HANDLE z,float value){if(active){if(expected_depth!=1||z.ptr!=expected_dsv.ptr||value!=0.75f)std::abort();++depth_clears;}}
static void spy_barriers(UINT n,const D3D12_RESOURCE_BARRIER*b){
    if(!active)return;
    const auto read=D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    for(UINT i=0;i<n;++i)if(b[i].Type==D3D12_RESOURCE_BARRIER_TYPE_TRANSITION){
        const auto&t=b[i].Transition;
        if(!expected_color&&t.pResource==expected_color_image)++depth_only_color_barriers;
        if(expected_depth==2&&t.pResource==expected_depth_image&&t.StateBefore==read&&t.StateAfter==D3D12_RESOURCE_STATE_DEPTH_WRITE)++depth_load_barriers;
        if(expected_color==2&&t.StateBefore==read&&t.StateAfter==D3D12_RESOURCE_STATE_RENDER_TARGET)++color_load_barriers;
    }
}
static void spy_srv(ID3D12Resource*r,const D3D12_SHADER_RESOURCE_VIEW_DESC*d){
    if(r&&r->GetDesc().Dimension==D3D12_RESOURCE_DIMENSION_TEXTURE2D&&r->GetDesc().Format==DXGI_FORMAT_R32_TYPELESS){
        if(!d||d->Format!=DXGI_FORMAT_R32_FLOAT||d->ViewDimension!=D3D12_SRV_DIMENSION_TEXTURE2D||d->Texture2D.MipLevels!=1)std::abort();
        ++depth_srvs;sampled_depth_srv=r;
    }
}
static void spy_dsv(ID3D12Resource*r,const D3D12_DEPTH_STENCIL_VIEW_DESC*d,D3D12_CPU_DESCRIPTOR_HANDLE z){
    if(r&&r->GetDesc().Format==DXGI_FORMAT_R32_TYPELESS){
        if(!d||d->Format!=DXGI_FORMAT_D32_FLOAT||d->ViewDimension!=D3D12_DSV_DIMENSION_TEXTURE2D)std::abort();
        ++depth_dsvs;sampled_depth_dsv=r;expected_dsv=z;
    }
}
template<class T>static T spy_feature(T f){++format_queries;return f;}
static UINT spy_map(UINT n){++host_ops;return n;}
static DWORD WINAPI spy_wait(HANDLE h,DWORD ms){++host_ops;return WaitForSingleObject(h,ms);}
#define Map(sub,...) Map(spy_map(sub),__VA_ARGS__)
#define CreateCommittedResource(h,fl,desc,...) CreateCommittedResource(h,fl,spy_resource(desc),__VA_ARGS__)
#define CreateGraphicsPipelineState(p,...) CreateGraphicsPipelineState(spy_pipeline(p),__VA_ARGS__)
#define OMSetRenderTargets(n,r,s,z) OMSetRenderTargets(n,r,s,z),spy_pass(n,r,z)
#define ClearRenderTargetView(...) ClearRenderTargetView(__VA_ARGS__),spy_color_clear()
#define ClearDepthStencilView(z,flags,v,...) ClearDepthStencilView(z,flags,v,__VA_ARGS__),spy_depth_clear(z,v)
#define ResourceBarrier(n,b) ResourceBarrier(n,b),spy_barriers(n,b)
#define CreateShaderResourceView(r,desc,to) CreateShaderResourceView(r,desc,to),spy_srv(r,desc)
#define CreateDepthStencilView(r,desc,to) CreateDepthStencilView(r,desc,to),spy_dsv(r,desc,to)
#define CheckFeatureSupport(a,b,c) CheckFeatureSupport(spy_feature(a),b,c)
#define DrawInstanced(...) DrawInstanced(__VA_ARGS__),++draws
#define ExecuteCommandLists(...) ExecuteCommandLists(__VA_ARGS__),++host_ops
#define WaitForSingleObject spy_wait
#include "rhi_d3d12.cpp"
#undef Map
#undef CreateCommittedResource
#undef CreateGraphicsPipelineState
#undef OMSetRenderTargets
#undef ClearRenderTargetView
#undef ClearDepthStencilView
#undef ResourceBarrier
#undef CreateShaderResourceView
#undef CreateDepthStencilView
#undef CheckFeatureSupport
#undef DrawInstanced
#undef ExecuteCommandLists
#undef WaitForSingleObject
#define CHECK(x) do{if(!(x)){std::fprintf(stderr,"D3D depth provider line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static Device*dev(rhi_t*r){return const_cast<Device*>(static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend())));}
extern "C" unsigned depth_test_images(){return images;}
extern "C" unsigned depth_test_depth_images(){return depth_images;}
extern "C" unsigned depth_test_draws(){return draws;}
extern "C" unsigned depth_test_host_ops(){return host_ops;}
extern "C" unsigned depth_test_queries(){return format_queries;}
extern "C" void depth_test_expect(unsigned color,unsigned depth){expected_color=color;expected_depth=depth;active=color||depth;}
extern "C" void depth_test_caps(rhi_t*r,uint32_t caps){dev(r)->target_caps=caps;}
extern "C" int depth_test_formats(rhi_t*r){
    auto*d=dev(r);CHECK(query_target_caps(d)==7u);
    D3D12_FEATURE_DATA_FORMAT_SUPPORT resource{},dsv{},srv{};
    resource.Format=DXGI_FORMAT_R32_TYPELESS;dsv.Format=DXGI_FORMAT_D32_FLOAT;srv.Format=DXGI_FORMAT_R32_FLOAT;
    CHECK(SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&resource,sizeof resource))&&
          SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&dsv,sizeof dsv))&&
          SUCCEEDED(d->device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT,&srv,sizeof srv)));
    CHECK(d32_formats_supported(resource.Support1,dsv.Support1,srv.Support1));
    const D3D12_FORMAT_SUPPORT1 tex=D3D12_FORMAT_SUPPORT1_TEXTURE2D;
    for(auto bit:{tex,D3D12_FORMAT_SUPPORT1_DEPTH_STENCIL})
        CHECK(!d32_formats_supported(resource.Support1,static_cast<D3D12_FORMAT_SUPPORT1>(dsv.Support1&~bit),srv.Support1));
    for(auto bit:{tex,D3D12_FORMAT_SUPPORT1_SHADER_LOAD,D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE})
        CHECK(!d32_formats_supported(resource.Support1,dsv.Support1,static_cast<D3D12_FORMAT_SUPPORT1>(srv.Support1&~bit)));
    CHECK(!d32_formats_supported(static_cast<D3D12_FORMAT_SUPPORT1>(resource.Support1&~tex),dsv.Support1,srv.Support1));
    return 0;
}
extern "C" int depth_test_target(rhi_t*r,rhi_target_t h,rhi_target_t small_target,rhi_texture_t color,rhi_texture_t depth,rhi_texture_t red,unsigned stored_color,unsigned stored_depth){
    auto*d=dev(r);auto*t=find(d->target,target_kind,h);auto*a=find(d->target,target_kind,small_target);
    auto*c=find(d->texture,texture_kind,color),*z=find(d->texture,texture_kind,depth),*s=find(d->texture,texture_kind,red);
    CHECK(!d->hwnd&&t&&a&&c&&z&&s&&t->depth&&t->color&&t->depth_slot!=UINT_MAX&&!a->depth&&a->depth_slot==UINT_MAX);
    CHECK(t->depth.Get()==sampled_depth_dsv&&t->depth.Get()==sampled_depth_srv&&t->depth.Get()==z->image.Get()&&t->color.Get()==c->image.Get()&&a->color.Get()==s->image.Get());
    CHECK(t->depth->GetDesc().Format==DXGI_FORMAT_R32_TYPELESS&&c->owner==(h&RHI_HANDLE_SLOT_MASK)&&z->owner==c->owner&&z->depth&&!c->depth);
    if(!expected_depth_image){expected_depth_image=t->depth.Get();expected_color_image=t->color.Get();}
    CHECK(t->depth.Get()==expected_depth_image&&t->color.Get()==expected_color_image&&t->color_written==!!stored_color&&t->depth_written==!!stored_depth);
    const auto read=D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE|D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    CHECK(t->color_state==(stored_color?read:D3D12_RESOURCE_STATE_RENDER_TARGET)&&t->depth_state==(stored_depth?read:D3D12_RESOURCE_STATE_DEPTH_WRITE));
    return 0;
}
extern "C" int depth_test_finish(rhi_t*r){
    auto*d=dev(r);CHECK(idle(d)==RHI_OK&&depth_psos==1&&depth_srvs==1&&depth_dsvs==1&&!depth_only_color_barriers&&
        observed_passes==42&&depth_clears==7&&color_clears==14&&depth_load_barriers==21&&color_load_barriers==14);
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
