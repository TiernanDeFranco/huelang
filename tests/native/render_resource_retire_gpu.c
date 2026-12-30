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

int main(int argc,char **argv)
{
    const char *shader_dir=argc>1?argv[1]:RHI_TARGET_SHADER_DIR;
    const int fallback=argc>2 && strcmp(argv[2],"--force-fallback")==0;
    rhi_device_desc_t dev={0};target_log_t log={0};rhi_t *rhi=NULL;GLFWwindow *window=NULL;
    const rhi_buffer_desc_t buffer={sizeof quad_vertices,quad_vertices};
    const rhi_sampler_desc_t sampler={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};
    const rhi_target_desc_t desc={TARGET_WIDTH,TARGET_HEIGHT,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    const uint8_t red[4]={255,0,0,255};
    const rhi_texture_desc_t texture={1,1,red};
    const rhi_raster_state_t raster={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    const float clear[4]={0,0,0,1};const rhi_pass_desc_t pass={{0,0,0,1}};
    rhi_texture_t source=0,output_color=0;
    rhi_pipeline_t pipeline=0;
    rhi_target_t output=0;target_draw_t data={0};
    rhi_buffer_t stale=0;uint32_t max_retired=0;
    rhi_texture_t old_texture=0;rhi_sampler_t old_sampler=0;rhi_pipeline_t old_pipeline=0;
    uint32_t max_texture=0,max_sampler=0,max_pipeline=0;
    uint8_t center[4],edge[4];int result=EXIT_FAILURE;
    glfwSetErrorCallback(glfw_error);
    if(!glfwInit()||!glfwVulkanSupported())goto done;
    glfwWindowHint(GLFW_CLIENT_API,GLFW_NO_API);glfwWindowHint(GLFW_VISIBLE,GLFW_FALSE);
    window=glfwCreateWindow(TARGET_WIDTH,TARGET_HEIGHT,"Hue buffer retirement",NULL,NULL);if(!window)goto done;
    dev.backend=rhi_vulkan_backend();dev.force_bindful_fallback=(uint32_t)fallback;dev.enable_validation=1;
    dev.log=rhi_log;dev.log_user=&log;dev.surface.extensions=glfwGetRequiredInstanceExtensions(&dev.surface.extension_count);
    dev.surface.create=create_surface;dev.surface.extent=surface_extent;dev.surface.user=window;
    if(!dev.surface.extensions||!check_result(rhi_init(&dev,&rhi),"init"))goto done;
    rv_t *vk=rhi->state;
    if(!check_result(rhi_create_target(rhi,&desc,&output,&output_color),"target"))goto done;
    for(int frame=0;frame<300;++frame){
        if(!check_result(rhi_create_texture(rhi,&texture,&source),"texture")||
           !check_result(rhi_create_sampler(rhi,&sampler,&data.sampler),"sampler")||
           !create_pipeline(rhi,shader_dir,&raster,&pipeline))goto done;
        data.image=source;
        if(source==old_texture||data.sampler==old_sampler||pipeline==old_pipeline)goto done;
        if(!check_result(rhi_create_buffer(rhi,&buffer,&data.vertices),"buffer")||data.vertices==stale)goto done;
        if(stale && (rv_find_buffer(vk,stale)||rhi_destroy_buffer(rhi,stale)!=RHI_ERROR_INVALID_HANDLE))goto done;
        if(!check_result(rhi_begin_frame(rhi),"begin frame")||
           !check_result(rhi_begin_target(rhi,output,clear),"target begin"))goto done;
        if(stale){
            target_draw_t invalid=data;invalid.vertices=stale;
            if(rhi_set_pipeline(rhi,old_pipeline)!=RHI_ERROR_INVALID_HANDLE||
               !check_result(rhi_set_pipeline(rhi,pipeline),"set valid pipeline")||
               !check_result(rhi_push_constants(rhi,&invalid,sizeof invalid),"push stale")||
               rhi_draw(rhi,6,0)!=RHI_ERROR_INVALID_HANDLE)goto done;
            invalid=data;invalid.image=old_texture;
            if(!check_result(rhi_push_constants(rhi,&invalid,sizeof invalid),"push old texture")||
               rhi_draw(rhi,6,0)!=RHI_ERROR_INVALID_HANDLE)goto done;
            invalid=data;invalid.sampler=old_sampler;
            if(!check_result(rhi_push_constants(rhi,&invalid,sizeof invalid),"push old sampler")||
               rhi_draw(rhi,6,0)!=RHI_ERROR_INVALID_HANDLE)goto done;
        }
        if(!draw_texture(rhi,pipeline,data)||
           !check_result(rhi_end_target(rhi),"target end")||
           !check_result(rhi_begin_pass(rhi,&pass),"pass")||
           !check_result(rhi_end_pass(rhi),"end pass")||
           !check_result(rhi_end_frame(rhi),"end frame"))goto done;
        stale=data.vertices;
        if(!check_result(rhi_destroy_buffer(rhi,stale),"retire")||
           rv_find_buffer(vk,stale)||rhi_destroy_buffer(rhi,stale)!=RHI_ERROR_INVALID_HANDLE)goto done;
        old_texture=source;old_sampler=data.sampler;old_pipeline=pipeline;
        if(!check_result(rhi_destroy_texture(rhi,source),"retire texture")||
           !check_result(rhi_destroy_sampler(rhi,data.sampler),"retire sampler")||
           !check_result(rhi_destroy_pipeline(rhi,pipeline),"retire pipeline")||
           rv_find_texture(vk,source)||rv_find_sampler(vk,data.sampler)||rv_find_pipeline(vk,pipeline)||
           rhi_destroy_texture(rhi,source)!=RHI_ERROR_INVALID_HANDLE||
           rhi_destroy_sampler(rhi,data.sampler)!=RHI_ERROR_INVALID_HANDLE||
           rhi_destroy_pipeline(rhi,pipeline)!=RHI_ERROR_INVALID_HANDLE)goto done;
        if(vk->resources.retired_textures>max_texture)max_texture=vk->resources.retired_textures;
        if(vk->resources.retired_samplers>max_sampler)max_sampler=vk->resources.retired_samplers;
        if(vk->resources.retired_pipelines>max_pipeline)max_pipeline=vk->resources.retired_pipelines;
        rhi_stats_t stats;
        if(rhi_stats(rhi,&stats)!=RHI_OK||stats.buffers!=0||stats.textures!=1||stats.samplers||stats.pipelines)goto done;
        if(vk->resources.retired_buffers>max_retired)max_retired=vk->resources.retired_buffers;
        if(vk->resources.retired_buffers>RV_FRAME_COUNT||vk->resources.retired_textures>RV_FRAME_COUNT||
           vk->resources.retired_samplers>RV_FRAME_COUNT||vk->resources.retired_pipelines>RV_FRAME_COUNT)goto done;
    }
    if(!sample_result(rhi,output,center,edge)||center[0]!=255||center[1]!=0||center[2]!=0)goto done;
    {
        uint32_t pending;
        if(!check_result(rv_poll_resource_frames(vk,&pending),"reap")||pending||vk->resources.retired_buffers||vk->resources.retired_textures||
            vk->resources.retired_samplers||vk->resources.retired_pipelines)goto done;
    }
    printf("retirement: bindless=%u frames=300 stale handles rejected max pending=%u final center=%u,%u,%u validation=%s\n",
           rhi_is_bindless(rhi),max_retired,center[0],center[1],center[2],log.validation_unavailable?"unavailable":"enabled");
    printf("max pending texture=%u sampler=%u pipeline=%u\n",max_texture,max_sampler,max_pipeline);
    result=EXIT_SUCCESS;
done:
    rhi_shutdown(rhi);if(window)glfwDestroyWindow(window);glfwTerminate();return log.validation_error?EXIT_FAILURE:result;
}
