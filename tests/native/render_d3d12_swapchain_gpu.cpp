#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <cstdio>
#include <fstream>
#include <vector>
#include <cstring>
extern "C" {
#include "rhi.h"
#include "rhi_targets.h"
}
static unsigned validation_errors=0;
static void log(void*,const char*m){fprintf(stderr,"%s\n",m);if(strstr(m,"validation ERROR"))++validation_errors;}
#define OK(e) do{auto rc=(e);if(rc!=RHI_OK){fprintf(stderr,"%s: %d\n",#e,rc);return 1;}}while(0)
static std::vector<char> load(const char*p){std::ifstream f(p,std::ios::binary);return {std::istreambuf_iterator<char>(f),{}};}
static LRESULT CALLBACK event(HWND w,UINT msg,WPARAM a,LPARAM b){return DefWindowProcW(w,msg,a,b);}
static void messages(){MSG m;while(PeekMessageW(&m,nullptr,0,0,PM_REMOVE)){TranslateMessage(&m);DispatchMessageW(&m);}}
int main(int argc,char**argv){
    if(argc<3)return 2;auto vs=load(argv[1]),ps=load(argv[2]);if(vs.empty()||ps.empty())return 2;
    HINSTANCE h=GetModuleHandleW(nullptr);WNDCLASSW wc{};wc.lpfnWndProc=event;wc.hInstance=h;wc.lpszClassName=L"HueD3D12RhiProbe";RegisterClassW(&wc);
    HWND window=CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,wc.lpszClassName,L"Hue D3D12 native test",WS_OVERLAPPEDWINDOW,0,0,180,180,nullptr,nullptr,h,nullptr);if(!window)return 2;
    rhi_device_desc_t d{};d.backend=rhi_d3d12_backend();d.log=log;d.enable_validation=1;d.surface.win32_hwnd=window;d.surface.win32_hinstance=h;rhi_t*r=nullptr;OK(rhi_init(&d,&r));
    rhi_capabilities_t caps{};OK(rhi_capabilities(r,&caps));if(!caps.timestamps)return 3;
    rhi_target_desc_t hd{128,128,1,RHI_TARGET_FORMAT_RGBA16_FLOAT};rhi_target_t src=0;rhi_texture_t st=0;OK(rhi_create_target(r,&hd,&src,&st));
    rhi_auto_bind_t binding{0,0,RHI_RESOURCE_TEXTURE};rhi_pipeline_desc_t p{};p.vertex.backend_data=vs.data();p.vertex.backend_data_size=vs.size();p.fragment.backend_data=ps.data();p.fragment.backend_data_size=ps.size();p.push_size=4;p.auto_bind=&binding;p.auto_bind_count=1;rhi_raster_state_t rs{RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t pipe=0;OK(rhi_create_raster_pipeline(r,&p,&rs,&pipe));
    const float hdr[4]={.5f,.25f,1,1};rhi_pass_desc_t clear{{0,0,0,1}};
    unsigned presented=0;uint64_t gpu=0;
    for(int f=0;f<12;++f){
        if(f==4){SetWindowPos(window,nullptr,0,0,240,240,SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOZORDER);messages();}
        if(f==8){ShowWindow(window,SW_SHOWMINNOACTIVE);messages();if(IsIconic(window)){if(rhi_begin_frame(r)!=RHI_SKIP){fprintf(stderr,"minimized surface did not skip\n");return 4;}printf("minimize skipped\n");}else return 4;ShowWindow(window,SW_SHOWNOACTIVATE);messages();}
        OK(rhi_begin_frame(r));OK(rhi_begin_target(r,src,hdr));OK(rhi_end_target(r));OK(rhi_begin_pass(r,&clear));OK(rhi_set_pipeline(r,pipe));OK(rhi_push_constants(r,&st,4));OK(rhi_draw(r,3,0));OK(rhi_end_pass(r));OK(rhi_end_frame(r));++presented;messages();
        rhi_stats_t stats{};OK(rhi_stats(r,&stats));gpu=stats.gpu_ns;if(f>=4&&!gpu)return 5;
    }
    printf("native HWND frames=%u timestamp=%llu ns resized=1 minimize+restore=1\n",presented,(unsigned long long)gpu);
    OK(rhi_destroy_target(r,src));OK(rhi_destroy_pipeline(r,pipe));rhi_shutdown(r);DestroyWindow(window);return validation_errors?6:0;
}
