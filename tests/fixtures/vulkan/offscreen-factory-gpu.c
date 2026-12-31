/* Compile the actual Vulkan provider into this independent GPU oracle so the
 * Vulkan WSI call seam can be counted without replacing any backend logic. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <vulkan/vulkan.h>
#include <vulkan/vulkan_win32.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned wsi_calls, wsi_extensions, semaphore_creates, wsi_submits,identity_queries;
static void spy_properties(VkPhysicalDevice d,VkPhysicalDeviceProperties2*p){
    for(const VkBaseOutStructure*next=(const VkBaseOutStructure*)p->pNext;next;next=next->pNext)
        if(next->sType==VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES)++identity_queries;
    vkGetPhysicalDeviceProperties2(d,p);
}
#define vkGetPhysicalDeviceProperties2 spy_properties
static void extensions(uint32_t count,const char*const* names){
    for(uint32_t i=0;i<count;++i)
        if(strstr(names[i],"surface")||strstr(names[i],"swapchain"))++wsi_extensions;
}
static VkResult spy_instance(const VkInstanceCreateInfo*i,const VkAllocationCallbacks*a,VkInstance*out){
    extensions(i->enabledExtensionCount,i->ppEnabledExtensionNames);return vkCreateInstance(i,a,out);
}
static VkResult spy_device(VkPhysicalDevice d,const VkDeviceCreateInfo*i,const VkAllocationCallbacks*a,VkDevice*out){
    extensions(i->enabledExtensionCount,i->ppEnabledExtensionNames);return vkCreateDevice(d,i,a,out);
}
static VkResult spy_submit(VkQueue q,uint32_t n,const VkSubmitInfo2*s,VkFence f){
    for(uint32_t i=0;i<n;++i)if(s[i].waitSemaphoreInfoCount||s[i].signalSemaphoreInfoCount)++wsi_submits;
    return vkQueueSubmit2(q,n,s,f);
}
#define vkCreateInstance spy_instance
#define vkCreateDevice spy_device
#define vkQueueSubmit2 spy_submit
#define vkCreateSemaphore(...) (++semaphore_creates,vkCreateSemaphore(__VA_ARGS__))
#define vkCreateWin32SurfaceKHR(...) (++wsi_calls,vkCreateWin32SurfaceKHR(__VA_ARGS__))
#define vkDestroySurfaceKHR(...) (++wsi_calls,vkDestroySurfaceKHR(__VA_ARGS__))
#define vkGetPhysicalDeviceSurfaceSupportKHR(...) (++wsi_calls,vkGetPhysicalDeviceSurfaceSupportKHR(__VA_ARGS__))
#define vkGetPhysicalDeviceSurfaceFormatsKHR(...) (++wsi_calls,vkGetPhysicalDeviceSurfaceFormatsKHR(__VA_ARGS__))
#define vkGetPhysicalDeviceSurfaceCapabilitiesKHR(...) (++wsi_calls,vkGetPhysicalDeviceSurfaceCapabilitiesKHR(__VA_ARGS__))
#define vkGetPhysicalDeviceSurfacePresentModesKHR(...) (++wsi_calls,vkGetPhysicalDeviceSurfacePresentModesKHR(__VA_ARGS__))
#define vkCreateSwapchainKHR(...) (++wsi_calls,vkCreateSwapchainKHR(__VA_ARGS__))
#define vkDestroySwapchainKHR(...) (++wsi_calls,vkDestroySwapchainKHR(__VA_ARGS__))
#define vkGetSwapchainImagesKHR(...) (++wsi_calls,vkGetSwapchainImagesKHR(__VA_ARGS__))
#define vkAcquireNextImageKHR(...) (++wsi_calls,vkAcquireNextImageKHR(__VA_ARGS__))
#define vkQueuePresentKHR(...) (++wsi_calls,vkQueuePresentKHR(__VA_ARGS__))
#define RHI_IMPLEMENTATION
#include "hue_vulkan.c"
static unsigned window_calls;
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

static int no_wsi(unsigned before){
    return !window_calls&&thread_windows()==before&&!wsi_calls&&!wsi_extensions&&!semaphore_creates&&!wsi_submits;
}
static int draw_target(rhi_t*r,rhi_target_t t,rhi_pipeline_t p,uint32_t mode){
    rhi_pass_desc_t pass={0};const float clear[]={0,0,0,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_pass(r,&pass)==RHI_ERROR_UNSUPPORTED);
    CHECK(rhi_begin_target(r,t,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,&mode,sizeof mode)==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}
static int pixels_ok(rhi_t*r,rhi_target_t t,unsigned mode){
    const unsigned expected[2][4]={{137,188,225,64},{225,137,188,128}};
    uint8_t pixels[160];memset(pixels,165,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};
    CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y){for(unsigned x=0;x<28;++x)CHECK(abs((int)pixels[y*32+x]-(int)expected[mode][x%4])<=1);for(unsigned x=28;x<32;++x)CHECK(pixels[y*32+x]==165);}
    return 0;
}
int main(int argc,char**argv){
    CHECK(argc==2);size_t len=0;uint8_t*blob=load_file(argv[1],&len);CHECK(blob&&len>=48);
    CHECK(le32(blob)==0x31505348u&&le32(blob+12)==4&&le32(blob+16)==0&&!le32(blob+20)&&!le32(blob+40)&&!le32(blob+44));
    const uint32_t*stage[4];size_t sizes[4],cursor=48;
    for(unsigned i=0;i<4;++i){size_t words=le32(blob+24+4*i);CHECK(words>=5&&words<=(len-cursor)/4);
        sizes[i]=words*4;stage[i]=(const uint32_t*)(blob+cursor);CHECK(le32(blob+cursor)==0x07230203u);cursor+=sizes[i];}
    CHECK(cursor==len);
    rhi_pipeline_desc_t shader={0};shader.push_size=4;
    shader.vertex.bindless_spirv=stage[0];shader.vertex.bindless_size=sizes[0];
    shader.fragment.bindless_spirv=stage[1];shader.fragment.bindless_size=sizes[1];
    shader.vertex.fallback_spirv=stage[2];shader.vertex.fallback_size=sizes[2];
    shader.fragment.fallback_spirv=stage[3];shader.fragment.fallback_size=sizes[3];
    unsigned before=thread_windows();int32_t status=123;
    CHECK(!hue_render_vulkan_open_offscreen(0,0,NULL));
    // A partial descriptor is a mistake, not permission to become headless.
    rhi_device_desc_t invalid={0};rhi_t*denied=NULL;invalid.backend=rhi_vulkan_backend();invalid.surface.user=&status;
    CHECK(rhi_init(&invalid,&denied)==RHI_ERROR_INVALID_ARGUMENT&&!denied);
    CHECK(no_wsi(before));
    rhi_cache_identity_t identities[2];memset(identities,0,sizeof identities);
    for(unsigned force=0;force<2;++force){
        const unsigned before_identity=identity_queries;
        rhi_t*r=hue_render_vulkan_open_offscreen(force,1,&status);CHECK(r&&status==RHI_OK&&no_wsi(before));
        CHECK(identity_queries==before_identity);
        const rv_t*ctx=(const rv_t*)r->state;
        CHECK(ctx->headless&&!ctx->surface&&!ctx->swapchain.handle&&!ctx->image_acquired);
        for(unsigned i=0;i<RV_FRAME_COUNT;++i)CHECK(ctx->frames[i].pool&&ctx->frames[i].fence&&!ctx->frames[i].acquired);
        rhi_capabilities_t cap={0};CHECK(rhi_capabilities(r,&cap)==RHI_OK&&cap.rgba8_srgb&&(!force||!cap.bindless));
        rhi_cache_identity_t identity={0},again={0};
        CHECK(rhi_cache_identity(r,&identity)==RHI_OK&&identity_queries==before_identity+1);
        VkPhysicalDeviceDriverProperties driver={.sType=VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
        VkPhysicalDeviceProperties2 props={.sType=VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,.pNext=&driver};
        vkGetPhysicalDeviceProperties2(ctx->physical,&props);
        CHECK(identity.schema==1&&identity.backend==RHI_CACHE_IDENTITY_VULKAN&&identity.bindless==cap.bindless);
        CHECK(identity.vendor_id==props.properties.vendorID&&identity.device_id==props.properties.deviceID&&
              identity.api_version==props.properties.apiVersion&&identity.driver_version==props.properties.driverVersion&&
              identity.driver_implementation==(uint32_t)driver.driverID&&memcmp(identity.pipeline_cache_uuid,props.properties.pipelineCacheUUID,16)==0);
        CHECK(identity.feature_flags==((cap.compute?RHI_CACHE_FEATURE_COMPUTE:0)|(cap.mesh_shaders?RHI_CACHE_FEATURE_MESH:0)|(cap.bc_compression?RHI_CACHE_FEATURE_BC:0)));
        CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
        identities[force]=identity;
        rhi_target_desc_t td={7,5,1,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t t=0;rhi_texture_t tex=0;
        CHECK(rhi_create_target(r,&td,&t,&tex)==RHI_OK&&t&&tex);
        rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t p=0;
        CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&p)==RHI_OK);
        for(unsigned i=0;i<4;++i){CHECK(!draw_target(r,t,p,i%2));CHECK(!pixels_ok(r,t,i%2));CHECK(no_wsi(before));}
        // More than the two flight slots without interim readback/device-idle.
        for(unsigned i=0;i<6;++i)CHECK(!draw_target(r,t,p,i%2));
        CHECK(!pixels_ok(r,t,1)&&!ctx->frame_recording&&!ctx->image_acquired);
        CHECK(rhi_destroy_pipeline(r,p)==RHI_OK&&rhi_destroy_target(r,t)==RHI_OK);
        uint8_t pixels[160];rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};CHECK(rhi_target_readback(r,t,&rb)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
        rhi_shutdown(r);CHECK(no_wsi(before));
        const unsigned after_queries=identity_queries;
        r=hue_render_vulkan_open_offscreen(force,0,&status);CHECK(r&&status==RHI_OK);
        CHECK(identity_queries==after_queries);
        CHECK(rhi_cache_identity(r,&again)==RHI_OK&&!memcmp(&identity,&again,sizeof identity));
        rhi_shutdown(r);CHECK(no_wsi(before));
        printf("PASS headless %s: 175 RGBA8_SRGB pixels, ten frames, no WSI/sem/window, swap pass rejected safely\n",cap.bindless?"bindless":"fallback");
    }
    if(identities[0].bindless!=identities[1].bindless)CHECK(memcmp(&identities[0],&identities[1],sizeof identities[0]));
    puts("PASS Vulkan selected physical identity, independent opens, actual modes and unchanged draw");
    HWND window=CreateWindowExW(0,L"STATIC",L"Hue Vulkan window control",WS_OVERLAPPEDWINDOW,0,0,64,64,NULL,NULL,GetModuleHandleW(NULL),NULL);CHECK(window&&!IsWindowVisible(window));
    rhi_t*r=hue_render_vulkan_open(window,0,1,&status);CHECK(r&&status==RHI_OK&&window_calls==1);
    rhi_pass_desc_t pass={0};CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_pass(r,&pass)==RHI_OK&&rhi_end_pass(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    rhi_shutdown(r);CHECK(DestroyWindow(window)&&thread_windows()==before&&wsi_calls&&wsi_extensions&&semaphore_creates&&wsi_submits);
    free(blob);puts("PASS existing hidden-window factory and actual WSI control");return 0;
}
