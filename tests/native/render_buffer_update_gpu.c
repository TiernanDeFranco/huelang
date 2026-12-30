#define GLFW_INCLUDE_VULKAN
#include <GLFW/glfw3.h>
#include <rhi.h>

#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef RHI_TARGET_SHADER_DIR
#define RHI_TARGET_SHADER_DIR "target/render_quad/shaders"
#endif

enum {
    TARGET_WIDTH = 64,
    TARGET_HEIGHT = 64,
    TARGET_ROW_PITCH = TARGET_WIDTH * 4 + 16,
    CHECKER_SIZE = 64,
    CHECKER_CELL = 8
};

typedef struct target_draw {
    rhi_buffer_t vertices;
    rhi_texture_t image;
    rhi_sampler_t sampler;
} target_draw_t;

typedef struct shader_file {
    uint32_t *words;
    size_t size;
} shader_file_t;

typedef struct target_log {
    int validation_error;
    int validation_unavailable;
} target_log_t;

static const float quad_vertices[][4] = {
    { -0.78f, -0.78f, 0.0f, 0.0f }, {  0.78f, -0.78f, 1.0f, 0.0f },
    {  0.78f,  0.78f, 1.0f, 1.0f }, { -0.78f, -0.78f, 0.0f, 0.0f },
    {  0.78f,  0.78f, 1.0f, 1.0f }, { -0.78f,  0.78f, 0.0f, 1.0f }
};

static const rhi_auto_bind_t target_bindings[] = {
    { offsetof(target_draw_t, vertices), 0, RHI_RESOURCE_BUFFER },
    { offsetof(target_draw_t, image), 1, RHI_RESOURCE_TEXTURE },
    { offsetof(target_draw_t, sampler), 2, RHI_RESOURCE_SAMPLER }
};

static int32_t create_surface(void *user, void *instance, void *surface)
{
    return (int32_t)glfwCreateWindowSurface((VkInstance)instance, user, NULL,
                                            (VkSurfaceKHR *)surface);
}

static void surface_extent(void *user, uint32_t *width, uint32_t *height)
{
    int w = 0, h = 0;
    glfwGetFramebufferSize((GLFWwindow *)user, &w, &h);
    *width = (uint32_t)w;
    *height = (uint32_t)h;
}

static void glfw_error(int code, const char *message)
{
    fprintf(stderr, "GLFW %d: %s\n", code, message);
}

static void rhi_log(void *user, const char *message)
{
    target_log_t *log = (target_log_t *)user;
    fprintf(stderr, "%s\n", message);
    if (strstr(message, "validation error") || strstr(message, "Validation Error"))
        log->validation_error = 1;
    if (strstr(message, "VK_LAYER_KHRONOS_validation unavailable"))
        log->validation_unavailable = 1;
}

static int check_result(rhi_result_t result, const char *call)
{
    if (result == RHI_OK) return 1;
    fprintf(stderr, "%s: %s (%d)\n", call, rhi_result_string(result), (int)result);
    return 0;
}

static int read_shader(const char *dir, const char *name, shader_file_t *shader)
{
    char path[4096];
    FILE *file;
    long size;
    int written = snprintf(path, sizeof(path), "%s/%s", dir, name);
    if (written < 0 || (size_t)written >= sizeof(path)) return 0;
    file = fopen(path, "rb");
    if (!file) return 0;
    if (fseek(file, 0, SEEK_END) != 0 || (size = ftell(file)) < 20 || size % 4 != 0 ||
        fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return 0;
    }
    shader->size = (size_t)size;
    shader->words = (uint32_t *)malloc(shader->size);
    if (!shader->words || fread(shader->words, 1, shader->size, file) != shader->size ||
        shader->words[0] != UINT32_C(0x07230203)) {
        free(shader->words);
        shader->words = NULL;
        shader->size = 0;
    }
    fclose(file);
    return shader->words != NULL;
}

static int create_pipeline(rhi_t *rhi, const char *shader_dir, const rhi_raster_state_t *state, rhi_pipeline_t *out)
{
    static const char *names[] = {
        "quad.bindless.vert.spv", "quad.bindless.frag.spv",
        "quad.fallback.vert.spv", "quad.fallback.frag.spv"
    };
    shader_file_t shaders[4] = { { 0, 0 }, { 0, 0 }, { 0, 0 }, { 0, 0 } };
    rhi_pipeline_desc_t desc = {0};
    size_t i;
    int ok = 0;
    for (i = 0; i < sizeof(shaders) / sizeof(shaders[0]); ++i) {
        if (!read_shader(shader_dir, names[i], &shaders[i])) {
            fprintf(stderr, "Cannot read SPIR-V: %s/%s\n", shader_dir, names[i]);
            goto done;
        }
    }
    desc.vertex.bindless_spirv = shaders[0].words;
    desc.vertex.bindless_size = shaders[0].size;
    desc.fragment.bindless_spirv = shaders[1].words;
    desc.fragment.bindless_size = shaders[1].size;
    desc.vertex.fallback_spirv = shaders[2].words;
    desc.vertex.fallback_size = shaders[2].size;
    desc.fragment.fallback_spirv = shaders[3].words;
    desc.fragment.fallback_size = shaders[3].size;
    desc.auto_bind = target_bindings;
    desc.auto_bind_count = sizeof(target_bindings) / sizeof(target_bindings[0]);
    desc.push_size = sizeof(target_draw_t);
    ok = check_result(rhi_create_raster_pipeline(rhi, &desc, state, out), "rhi_create_raster_pipeline");
done:
    for (i = 0; i < sizeof(shaders) / sizeof(shaders[0]); ++i) free(shaders[i].words);
    return ok;
}

static int draw_texture(rhi_t *rhi, rhi_pipeline_t pipeline, target_draw_t draw_data)
{
    return check_result(rhi_set_pipeline(rhi,pipeline),"set pipeline") &&
           check_result(rhi_push_constants(rhi,&draw_data,sizeof draw_data),"push") &&
           check_result(rhi_draw(rhi,6,0),"draw");
}

static int sample_result(rhi_t *rhi, rhi_target_t target, uint8_t center[4], uint8_t edge[4])
{
    uint8_t pixels[TARGET_HEIGHT*TARGET_ROW_PITCH];
    rhi_target_readback_desc_t readback={pixels,sizeof pixels,TARGET_ROW_PITCH};
    if (!check_result(rhi_target_readback(rhi,target,&readback),"readback")) return 0;
    memcpy(center,pixels+(TARGET_WIDTH/2)*4+(TARGET_HEIGHT/2)*TARGET_ROW_PITCH,4);
    memcpy(edge,pixels+9*4+(TARGET_HEIGHT/2)*TARGET_ROW_PITCH,4);
    return 1;
}

#include "rhi_vulkan.c"
#define TEST_BYTES (2u*1024u*1024u)
int main(int argc,char **argv){
    const char *shader_dir=argc>1?argv[1]:RHI_TARGET_SHADER_DIR;
    const int fallback=argc>2&&strcmp(argv[2],"--force-fallback")==0;
    rhi_device_desc_t dev={0};target_log_t log={0};rhi_t *rhi=NULL;GLFWwindow *window=NULL;
    uint8_t *large=calloc(1,TEST_BYTES);if(!large)return EXIT_FAILURE;
    float shifted[6][4];memcpy(shifted,quad_vertices,sizeof shifted);
    for(size_t i=0;i<6;++i)shifted[i][0]+=2.0f;
    memcpy(large,quad_vertices,sizeof quad_vertices);
    const rhi_buffer_desc_t buffer={TEST_BYTES,large};
    const rhi_sampler_desc_t sampler={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};
    const rhi_target_desc_t desc={TARGET_WIDTH,TARGET_HEIGHT,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    const uint8_t red[4]={255,0,0,255};const rhi_texture_desc_t texture={1,1,red};
    const rhi_raster_state_t raster={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    const float clear[4]={0,0,0,1};const rhi_pass_desc_t pass={{0,0,0,1}};
    rhi_texture_t source=0,color_a=0,color_b=0; rhi_pipeline_t pipeline=0;
    rhi_target_t target_a=0,target_b=0; target_draw_t data={0};uint8_t center[4],edge[4];
    uint32_t dummy=42;rhi_buffer_t transient=0;int result=EXIT_FAILURE;
    glfwSetErrorCallback(glfw_error);
    if(!glfwInit()||!glfwVulkanSupported())goto done;
    glfwWindowHint(GLFW_CLIENT_API,GLFW_NO_API);glfwWindowHint(GLFW_VISIBLE,GLFW_FALSE);
    window=glfwCreateWindow(TARGET_WIDTH,TARGET_HEIGHT,"Hue dirty range",NULL,NULL);if(!window)goto done;
    dev.backend=rhi_vulkan_backend();dev.force_bindful_fallback=(uint32_t)fallback;dev.enable_validation=1;
    dev.log=rhi_log;dev.log_user=&log;dev.surface.extensions=glfwGetRequiredInstanceExtensions(&dev.surface.extension_count);
    dev.surface.create=create_surface;dev.surface.extent=surface_extent;dev.surface.user=window;
    if(!dev.surface.extensions||!check_result(rhi_init(&dev,&rhi),"init"))goto done;
    if(!check_result(rhi_create_buffer(rhi,&buffer,&data.vertices),"persistent")||
       !check_result(rhi_create_sampler(rhi,&sampler,&data.sampler),"sampler")||
       !check_result(rhi_create_texture(rhi,&texture,&source),"red")||
       !check_result(rhi_create_target(rhi,&desc,&target_a,&color_a),"a")||
       !check_result(rhi_create_target(rhi,&desc,&target_b,&color_b),"b")||
       !create_pipeline(rhi,shader_dir,&raster,&pipeline))goto done;
    data.image=source;
    if(rhi_update_buffer(rhi,data.vertices,0,quad_vertices,sizeof quad_vertices)!=RHI_ERROR_INVALID_STATE)goto done;
    if(!check_result(rhi_begin_frame(rhi),"frame")||
       rhi_update_buffer(rhi,data.vertices,1,&dummy,4)!=RHI_ERROR_INVALID_ARGUMENT||
       rhi_update_buffer(rhi,data.vertices,TEST_BYTES-4,quad_vertices,sizeof quad_vertices)!=RHI_ERROR_INVALID_ARGUMENT||
       !check_result(rhi_upload_buffer(rhi,&dummy,4,&transient),"transient")||
       rhi_update_buffer(rhi,transient,0,&dummy,4)!=RHI_ERROR_INVALID_HANDLE||
       !check_result(rhi_update_buffer(rhi,data.vertices,0,large,TEST_BYTES),"large update"))goto done;
    {
        const rhi_backend_t *actual=rhi->backend;
        rhi_backend_ext_t legacy=*(const rhi_backend_ext_t *)actual;
        legacy.core.abi_version=RHI_BACKEND_EXT_ABI_VERSION;
        rhi->backend=&legacy.core;
        rhi_result_t legacy_result=rhi_update_buffer(rhi,data.vertices,0,&dummy,4);
        rhi->backend=actual;
        if(legacy_result!=RHI_ERROR_UNSUPPORTED)goto done;
    }
    memset(large,0,TEST_BYTES); /* source is copied before the API returns */
    for(uint32_t i=0;i<160;++i){
        if(!check_result(rhi_update_buffer(rhi,data.vertices,256+4*i,&dummy,4),"descriptor-free small update"))goto done;
    }
    if(!check_result(rhi_begin_target(rhi,target_a,clear),"a begin")||
       rhi_update_buffer(rhi,data.vertices,0,shifted,sizeof shifted)!=RHI_ERROR_INVALID_STATE||
       !draw_texture(rhi,pipeline,data)||!check_result(rhi_end_target(rhi),"a end")||
       !check_result(rhi_update_buffer(rhi,data.vertices,0,shifted,sizeof shifted),"shift")||
       !check_result(rhi_begin_target(rhi,target_b,clear),"b begin")||
       !draw_texture(rhi,pipeline,data)||!check_result(rhi_end_target(rhi),"b end")||
       !check_result(rhi_begin_pass(rhi,&pass),"pass")||!check_result(rhi_end_pass(rhi),"end pass")||
       !check_result(rhi_end_frame(rhi),"end frame"))goto done;
    if(!sample_result(rhi,target_a,center,edge)||center[0]!=255||center[1]!=0||
       !sample_result(rhi,target_b,center,edge)||center[0]!=0)goto done;
    rhi_stats_t stats;
    if(rhi_stats(rhi,&stats)!=RHI_OK||stats.uploaded_bytes!=TEST_BYTES+4+160*4+sizeof shifted||stats.uploads!=163)goto done;
    rv_t *vk=rhi->state;
    if(vk->frames[vk->last_frame].resources.upload_slots_used!=1)goto done;
    printf("first frame %llu bytes, %u updates/uploads, one descriptor; two passes red then black\n",
           (unsigned long long)stats.uploaded_bytes,stats.uploads);
    for(int i=0;i<300;++i){
        const void *next=i%2?(const void*)quad_vertices:(const void*)shifted;
        if(!check_result(rhi_begin_frame(rhi),"frame")||
           !check_result(rhi_update_buffer(rhi,data.vertices,0,next,sizeof shifted),"dirty range")||
           !check_result(rhi_begin_target(rhi,target_a,clear),"a")||
           !draw_texture(rhi,pipeline,data)||!check_result(rhi_end_target(rhi),"a end")||
           !check_result(rhi_begin_pass(rhi,&pass),"pass")||!check_result(rhi_end_pass(rhi),"end pass")||
           !check_result(rhi_end_frame(rhi),"end frame"))goto done;
    }
    if(!sample_result(rhi,target_a,center,edge)||center[0]!=255||center[1]!=0||center[2]!=0)goto done;
    if(!check_result(rhi_destroy_buffer(rhi,data.vertices),"retire"))goto done;
    if(!check_result(rhi_begin_frame(rhi),"frame after retire")||
       rhi_update_buffer(rhi,data.vertices,0,quad_vertices,sizeof quad_vertices)!=RHI_ERROR_INVALID_HANDLE||
       !check_result(rhi_begin_pass(rhi,&pass),"pass")||!check_result(rhi_end_pass(rhi),"end pass")||
       !check_result(rhi_end_frame(rhi),"end frame"))goto done;
    printf("300 ordered dirty updates: bindless=%u final center=%u,%u,%u validation=%s\n",rhi_is_bindless(rhi),center[0],center[1],center[2],log.validation_unavailable?"unavailable":"enabled");
    result=EXIT_SUCCESS;
done:
    free(large);rhi_shutdown(rhi);if(window)glfwDestroyWindow(window);glfwTerminate();
    return log.validation_error?EXIT_FAILURE:result;
}
