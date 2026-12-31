/* Real D3D12 bridge, with a window accessor spy and explicit GPU readback. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern int check_d3d12_identity(const rhi_cache_identity_t*);
extern void *hue_render_d3d12_open_offscreen(uint32_t,uint32_t,int32_t*);
extern void *hue_render_d3d12_open(void*,uint32_t,int32_t*);
extern void *hue_render_d3d12_open_with_options(void*,uint32_t,uint32_t,int32_t*);
static unsigned window_calls,identity_loads;
HMODULE WINAPI hue_test_LoadLibraryExW(LPCWSTR name,HANDLE file,DWORD flags){
    ++identity_loads;
    if(wcscmp(name,L"dxcore.dll")||file||flags!=LOAD_LIBRARY_SEARCH_SYSTEM32)return NULL;
    return LoadLibraryExW(name,file,flags);
}
void *hue_window_native_hwnd(void *window){++window_calls;return window;}
static BOOL CALLBACK count_window(HWND hwnd,LPARAM data){(void)hwnd; ++*(unsigned*)data;return TRUE;}
static unsigned thread_windows(void){unsigned n=0;EnumThreadWindows(GetCurrentThreadId(),count_window,(LPARAM)&n);return n;}
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t le32(const uint8_t*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static uint8_t*load_file(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);if(n<32||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint8_t*data=malloc((size_t)n);if(!data){fclose(f);return NULL;}
    if(fread(data,1,(size_t)n,f)!=(size_t)n){free(data);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return data;
}
int main(int argc,char**argv){
    CHECK(argc==2);size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob);
    CHECK(le32(blob)==0x31584448u&&le32(blob+12)==4&&le32(blob+16)==0&&le32(blob+28)==1);
    size_t vs=le32(blob+20),ps=le32(blob+24);CHECK(vs>=4&&vs<=len-32&&ps==len-32-vs&&ps>=4);
    CHECK(!memcmp(blob+32,"DXBC",4)&&!memcmp(blob+32+vs,"DXBC",4));
    rhi_pipeline_desc_t shader={0};shader.vertex.backend_data=blob+32;shader.vertex.backend_data_size=vs;shader.fragment.backend_data=blob+32+vs;shader.fragment.backend_data_size=ps;shader.push_size=4;
    unsigned before=thread_windows();int32_t status=123;
    CHECK(!hue_render_d3d12_open_offscreen(0,0,NULL));
    CHECK(!hue_render_d3d12_open_offscreen(1,1,&status)&&status==RHI_ERROR_UNSUPPORTED);
    CHECK(!window_calls&&thread_windows()==before);
    rhi_t*r=hue_render_d3d12_open_offscreen(0,1,&status);CHECK(r&&status==RHI_OK);
    CHECK(!window_calls&&thread_windows()==before&&identity_loads==0);
    rhi_capabilities_t cap={0};CHECK(rhi_capabilities(r,&cap)==RHI_OK&&cap.bindless&&cap.rgba8_srgb&&cap.compute);
    rhi_cache_identity_t identity={0},again={0};
    CHECK(rhi_cache_identity(r,&identity)==RHI_OK&&identity_loads==1);
    CHECK(identity.schema==1&&identity.backend==RHI_CACHE_IDENTITY_D3D12&&identity.bindless==1&&identity.feature_flags==RHI_CACHE_FEATURE_COMPUTE);
    CHECK(check_d3d12_identity(&identity)==0);
    CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
    rhi_target_desc_t td={7,5,1,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t t=0;rhi_texture_t tex=0;
    CHECK(rhi_create_target(r,&td,&t,&tex)==RHI_OK&&t&&tex);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&p)==RHI_OK);
    rhi_pass_desc_t pass={0};const float clear[]={0,0,0,0};
    const unsigned expected[2][4]={{137,188,225,64},{225,137,188,128}};
    for(unsigned frame=0;frame<4;++frame){uint32_t mode=frame%2;
        CHECK(rhi_begin_frame(r)==RHI_OK);
        CHECK(rhi_begin_pass(r,&pass)==RHI_ERROR_UNSUPPORTED);
        CHECK(rhi_begin_target(r,t,clear)==RHI_OK);
        CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,&mode,sizeof mode)==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
        uint8_t pixels[160];memset(pixels,165,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};
        CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
        for(unsigned y=0;y<5;++y){for(unsigned x=0;x<28;++x)CHECK(abs((int)pixels[y*32+x]-(int)expected[mode][x%4])<=1);for(unsigned x=28;x<32;++x)CHECK(pixels[y*32+x]==165);}
        CHECK(!window_calls&&thread_windows()==before);
    }
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK);
    uint8_t pixels[160];rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};CHECK(rhi_target_readback(r,t,&rb)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
    rhi_shutdown(r);CHECK(!window_calls&&thread_windows()==before);
    const unsigned after_loads=identity_loads;
    r=hue_render_d3d12_open_offscreen(0,0,&status);CHECK(r&&status==RHI_OK&&identity_loads==after_loads);
    CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
    rhi_shutdown(r);CHECK(!window_calls&&thread_windows()==before);
    puts("PASS D3D12 selected identity, independent opens and unchanged draw");
    puts("PASS headless factory: 140 RGBA8_SRGB pixels, no window accessor calls or windows, swap pass rejected safely");
    // Separate hidden-window regression: verify existing factory still uses its HWND.
    HWND window=CreateWindowExW(0,L"STATIC",L"Hue RHI window control",WS_OVERLAPPEDWINDOW,0,0,64,64,NULL,NULL,GetModuleHandleW(NULL),NULL);CHECK(window&&!IsWindowVisible(window));
    CHECK(!hue_render_d3d12_open_with_options(window,1,0,&status)&&status==RHI_ERROR_UNSUPPORTED&&!window_calls);
    r=hue_render_d3d12_open(window,0,&status);CHECK(r&&status==RHI_OK&&window_calls==1);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_pass(r,&pass)==RHI_OK&&rhi_end_pass(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    rhi_shutdown(r);CHECK(DestroyWindow(window)&&thread_windows()==before);
    free(blob);puts("PASS existing hidden-window factory and swapchain control");return 0;
}
