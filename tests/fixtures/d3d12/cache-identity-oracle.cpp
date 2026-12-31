#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <dxgi1_6.h>
#include <d3d12.h>
#include <wrl/client.h>
#include <cstdio>
extern "C" {
#include "rhi.h"
}
using Microsoft::WRL::ComPtr;
extern "C" int check_d3d12_identity(const rhi_cache_identity_t* value)
{
    ComPtr<IDXGIFactory6> factory;
    if(FAILED(CreateDXGIFactory2(0,IID_PPV_ARGS(&factory))))return 1;
    // Independent witness: reproduce the documented hardware-selection rule,
    // then check native DXGI hardware properties and the driver package version.
    ComPtr<IDXGIAdapter1> adapter;
    ComPtr<ID3D12Device> device;
    DXGI_ADAPTER_DESC1 desc{};
    for(UINT i=0;factory->EnumAdapterByGpuPreference(i,DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,IID_PPV_ARGS(&adapter))==S_OK;++i){
        if(SUCCEEDED(adapter->GetDesc1(&desc))&&!(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)&&
           SUCCEEDED(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&device))))break;
        adapter.Reset();
    }
    if(!device||!adapter)return 2;
    if(value->vendor_id!=desc.VendorId||value->device_id!=desc.DeviceId||
       value->subsystem_id!=desc.SubSysId||value->revision!=desc.Revision||
       value->node_count!=device->GetNodeCount())return 3;
    D3D12_FEATURE_DATA_D3D12_OPTIONS opts{};
    if(FAILED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS,&opts,sizeof opts))||
       value->binding_tier!=UINT(opts.ResourceBindingTier))return 4;
    LARGE_INTEGER version{};
    if(FAILED(adapter->CheckInterfaceSupport(__uuidof(IDXGIDevice),&version))||!version.QuadPart)return 5;
    if(value->driver_version!=(uint64_t)version.QuadPart)return 6;
    puts("PASS independent DXGI selected hardware and driver package version match");
    return 0;
}
