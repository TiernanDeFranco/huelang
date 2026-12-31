/* Test-only interception of return codes. Ordinary provider has no fault
 * injection API. The real GPU test uses native buffers/frames/targets;
 * an injected unknown result is not claimed to be a real device loss. */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#include <stdio.h>
static unsigned fail_idle,fail_submit,idle_calls,submit_calls;
static VkFence fail_transfer_fence;
static unsigned accepted_transfer,intercepted_transfer;
static VkResult VKAPI_CALL test_idle(VkDevice d){
    ++idle_calls;if(fail_idle)return VK_ERROR_UNKNOWN;
    return vkDeviceWaitIdle(d);
}
static VkResult VKAPI_CALL test_submit(VkQueue q,uint32_t count,const VkSubmitInfo2 *submits,VkFence fence){
    ++submit_calls;if(fail_submit)return VK_ERROR_OUT_OF_HOST_MEMORY;
    VkResult result=vkQueueSubmit2(q,count,submits,fence);
    if(result==VK_SUCCESS&&fail_transfer_fence&&fence==fail_transfer_fence)++accepted_transfer;
    return result;
}
static VkResult VKAPI_CALL test_wait(VkDevice d,uint32_t count,const VkFence *fences,VkBool32 all,uint64_t timeout){
    if(fail_transfer_fence&&accepted_transfer&&count==1&&fences[0]==fail_transfer_fence){
        ++intercepted_transfer;return VK_ERROR_UNKNOWN;
    }
    return vkWaitForFences(d,count,fences,all,timeout);
}
#define vkDeviceWaitIdle test_idle
#define vkQueueSubmit2 test_submit
#define vkWaitForFences test_wait
#include "rhi_vulkan.c"
#undef vkWaitForFences
#undef vkQueueSubmit2
#undef vkDeviceWaitIdle
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
struct Logs {unsigned count,validation_errors;};
static void log_message(void *user,const char *message){
    struct Logs *logs=user;++logs->count;
    if(strstr(message,"Vulkan validation error"))++logs->validation_errors;
    fprintf(stderr,"%s\n",message);
}
static int acquire_submit_failure(void){
    rv_t *fake=calloc(1,sizeof *fake),*old=atomic_load_explicit(&rv_quarantine_list,memory_order_acquire);
    struct Logs logs={0};
    CHECK(fake);fake->log=log_message;fake->log_user=&logs;
    // Fake handles are never passed to a native driver: the test_submit
    // wrapper always rejects this isolated synthetic acquire cleanup.
    fake->device=(VkDevice)(uintptr_t)1;
    fake->graphics_queue=(VkQueue)(uintptr_t)1;
    fake->frames[0].acquired=(VkSemaphore)(uintptr_t)1;
    fake->image_acquired=1;
    const unsigned idle_before=idle_calls,submit_before=submit_calls;
    fail_submit=1;rv_shutdown(fake);fail_submit=0;
    CHECK(idle_calls==idle_before&&submit_calls==submit_before+1);
    CHECK(atomic_load_explicit(&rv_quarantine_list,memory_order_acquire)==fake&&fake->quarantine_next==old);
    CHECK(fake->failed&&!fake->log&&!fake->log_user&&logs.count>=2);
    unsigned count=logs.count;rv_log(fake,"must not call detached logger");CHECK(logs.count==count);
    // Remove and free the wholly synthetic object; never invoke Vulkan on it.
    atomic_store_explicit(&rv_quarantine_list,old,memory_order_release);free(fake);
    return 0;
}
static int actual_unknown_completion(uint32_t fallback){
    struct Logs logs={0};
    const rhi_device_desc_t d={.backend=rhi_vulkan_backend(),.force_bindful_fallback=fallback,
        .enable_validation=1,.log=log_message,.log_user=&logs};
    rhi_t *r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
    rv_t *ctx=(rv_t*)rhi_backend_state_if(r,rhi_vulkan_backend());CHECK(ctx&&ctx->headless);
    if(fallback)CHECK(!ctx->bindless);else CHECK(ctx->bindless);
    uint32_t value=0x12345678;rhi_buffer_t buffer=0;
    const rhi_buffer_desc_t bd={sizeof value,&value};CHECK(rhi_create_buffer(r,&bd,&buffer)==RHI_OK&&buffer);
    const rhi_target_desc_t td={7,5,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t target=0;rhi_texture_t texture=0;
    CHECK(rhi_create_target(r,&td,&target,&texture)==RHI_OK&&target&&texture);
    const float clear[]={0.25f,0.5f,0.75f,1.0f};
    CHECK(rhi_begin_frame(r)==RHI_OK);
    value=0x89abcdef;CHECK(rhi_update_buffer(r,buffer,0,&value,sizeof value)==RHI_OK);
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    rv_buffer_t *slot=rv_find_buffer(ctx,buffer);rv_target_t *t=rv_target_find(ctx,target);
    rv_texture_t *color=rv_find_texture(ctx,texture);
    CHECK(slot&&t&&color&&slot->buffer&&color->image);
    const VkBuffer native_buffer=slot->buffer;const VkImage native_image=color->image;
    unsigned retired=ctx->resources.retired_buffers,targets=ctx->resources.retired_targets;
    // Simulate unknown accepted transfer completion: ordinary graphics fences
    // cannot establish that this source image/buffer is no longer referenced.
    ctx->failed=1;ctx->resources.transfer_pending=VK_TRUE;
    CHECK(rhi_destroy_buffer(r,buffer)==RHI_ERROR_BACKEND);
    CHECK(rhi_destroy_target(r,target)==RHI_ERROR_BACKEND);
    CHECK(rhi_begin_frame(r)==RHI_ERROR_BACKEND);
    CHECK(slot->buffer==native_buffer&&color->image==native_image&&
          ctx->resources.retired_buffers==retired&&ctx->resources.retired_targets==targets);
    // The preceding state manipulation was synthetic and did not submit
    // an unresolved transfer. Restore it, then exercise the actual failure
    // branch AFTER a real target readback transfer was accepted by Vulkan.
    ctx->failed=0;ctx->resources.transfer_pending=VK_FALSE;
    uint8_t pixels[7*5*4];memset(pixels,0xa5,sizeof pixels);
    rhi_target_readback_desc_t rb={pixels,sizeof pixels,7*4};
    fail_transfer_fence=ctx->resources.transfer_fence;accepted_transfer=0;intercepted_transfer=0;
    CHECK(rhi_target_readback(r,target,&rb)==RHI_ERROR_BACKEND);
    CHECK(accepted_transfer==1&&intercepted_transfer==1&&ctx->failed&&ctx->resources.transfer_pending);
    for(size_t i=0;i<sizeof pixels;++i)CHECK(pixels[i]==0xa5);
    const VkBuffer staging=ctx->resources.transfer_staging.buffer;
    CHECK(staging&&ctx->resources.transfer_staging.memory);
    CHECK(rhi_destroy_target(r,target)==RHI_ERROR_BACKEND&&rhi_destroy_buffer(r,buffer)==RHI_ERROR_BACKEND);
    CHECK(slot->buffer==native_buffer&&color->image==native_image&&
          ctx->resources.retired_buffers==retired&&ctx->resources.retired_targets==targets);
    rv_t *old=atomic_load_explicit(&rv_quarantine_list,memory_order_acquire);
    unsigned idle_before=idle_calls;
    fail_idle=1;rhi_shutdown(r);fail_idle=0;
    // Public wrapper is gone. Native ctx and its live resource ownership remain.
    CHECK(idle_calls==idle_before+1&&atomic_load_explicit(&rv_quarantine_list,memory_order_acquire)==ctx);
    CHECK(ctx->quarantine_next==old&&ctx->device&&slot->buffer==native_buffer&&color->image==native_image&&
          ctx->resources.transfer_staging.buffer==staging);
    CHECK(ctx->failed&&!ctx->debug_messenger&&!ctx->destroy_debug&&!ctx->log&&!ctx->log_user);
    CHECK(!ctx->surface_desc.create&&!ctx->surface_desc.extent&&!ctx->surface_desc.user);
    unsigned count=logs.count;rv_log(ctx,"must not call detached logger");
    // Instance pNext debug callback may be used during vkDestroyInstance.
    // It retains only the detached ctx, not the borrowed caller logger.
    VkDebugUtilsMessengerCallbackDataEXT event={.pMessage="detached message"};
    CHECK(rv_debug_message(VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT,
          VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT,&event,ctx)==VK_FALSE);
    CHECK(logs.count==count&&!logs.validation_errors);
    // Test-only recovery: restore real wait and clean only after driver proves
    // completion. Production never reopens or reuses quarantined devices.
    atomic_store_explicit(&rv_quarantine_list,old,memory_order_release);
    fail_transfer_fence=VK_NULL_HANDLE;
    rv_shutdown(ctx);
    CHECK(idle_calls==idle_before+2&&atomic_load_explicit(&rv_quarantine_list,memory_order_acquire)==old);
    CHECK(logs.count==count&&!logs.validation_errors);
    puts("PASS actual accepted readback transfer failure keeps staging/source and caller bytes untouched");
    printf("PASS Vulkan terminal slot and unknown completion retain native ownership; fallback=%u\n",fallback);
    return 0;
}
int main(void){
    CHECK(rv_completion_safe(VK_SUCCESS)&&rv_completion_safe(VK_ERROR_DEVICE_LOST));
    CHECK(!rv_completion_safe(VK_ERROR_UNKNOWN)&&!rv_completion_safe(VK_ERROR_OUT_OF_HOST_MEMORY)&&!rv_completion_safe(VK_TIMEOUT));
    CHECK(!acquire_submit_failure());
    CHECK(!actual_unknown_completion(0)&&!actual_unknown_completion(1));
    puts("PASS Vulkan shutdown acquire failure and terminal retirement protocol");
    return 0;
}
