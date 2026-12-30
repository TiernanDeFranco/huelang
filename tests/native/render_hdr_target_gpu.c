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
static int create_hdr_pipeline(rhi_t*rhi,const char*dir,const rhi_raster_state_t*state,rhi_pipeline_t*out){
    const char*names[]={"hdr.bindless.vert.spv","hdr.bindless.frag.spv","hdr.fallback.vert.spv","hdr.fallback.frag.spv"};
    shader_file_t shaders[4]={{0,0},{0,0},{0,0},{0,0}};int ok=0;
    for(unsigned i=0;i<4;++i)if(!read_shader(dir,names[i],shaders+i))goto done;
    rhi_pipeline_desc_t d={0};
    d.vertex.bindless_spirv=shaders[0].words;d.vertex.bindless_size=shaders[0].size;
    d.fragment.bindless_spirv=shaders[1].words;d.fragment.bindless_size=shaders[1].size;
    d.vertex.fallback_spirv=shaders[2].words;d.vertex.fallback_size=shaders[2].size;
    d.fragment.fallback_spirv=shaders[3].words;d.fragment.fallback_size=shaders[3].size;
    ok=check_result(rhi_create_target_raster_pipeline(rhi,&d,state,RHI_TARGET_FORMAT_RGBA16_FLOAT,out),"HDR pipeline");
done:
    for(unsigned i=0;i<4;++i)free(shaders[i].words);
    return ok;
}
int main(int argc,char**argv){
    if(argc<3)return EXIT_FAILURE;
    const char*shader_dir=argv[1],*hdr_dir=argv[2];int fallback=argc>3&&!strcmp(argv[3],"--force-fallback");
    rhi_t*rhi=NULL;GLFWwindow*window=NULL;target_log_t log={0};rhi_device_desc_t dev={0};
    const rhi_raster_state_t raster={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    const rhi_target_desc_t hdr_desc={TARGET_WIDTH,TARGET_HEIGHT,1,RHI_TARGET_FORMAT_RGBA16_FLOAT},
        sdr_desc={TARGET_WIDTH,TARGET_HEIGHT,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    const rhi_buffer_desc_t buffer={sizeof quad_vertices,quad_vertices};
    const rhi_sampler_desc_t sampler={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};
    const float clear[4]={0,0,0,1};const rhi_pass_desc_t pass={{0,0,0,1}};
    rhi_target_t hdr=0,sdr=0;rhi_texture_t hdr_color=0,sdr_color=0,depth=0;
    rhi_pipeline_t hdr_pipeline=0,sdr_pipeline=0;target_draw_t data={0};
    int result=EXIT_FAILURE;
    glfwSetErrorCallback(glfw_error);if(!glfwInit()||!glfwVulkanSupported())goto done;
    glfwWindowHint(GLFW_CLIENT_API,GLFW_NO_API);glfwWindowHint(GLFW_VISIBLE,GLFW_FALSE);
    window=glfwCreateWindow(TARGET_WIDTH,TARGET_HEIGHT,"Hue HDR target",NULL,NULL);if(!window)goto done;
    dev.backend=rhi_vulkan_backend();dev.force_bindful_fallback=(uint32_t)fallback;dev.enable_validation=1;
    dev.log=rhi_log;dev.log_user=&log;dev.surface.extensions=glfwGetRequiredInstanceExtensions(&dev.surface.extension_count);
    dev.surface.create=create_surface;dev.surface.extent=surface_extent;dev.surface.user=window;
    if(!dev.surface.extensions||!check_result(rhi_init(&dev,&rhi),"init"))goto done;
    if(!check_result(rhi_create_target_with_depth(rhi,&hdr_desc,&hdr,&hdr_color,&depth),"HDR target")||
       !check_result(rhi_create_target(rhi,&sdr_desc,&sdr,&sdr_color),"SDR target")||
       !create_hdr_pipeline(rhi,hdr_dir,&raster,&hdr_pipeline)||!create_pipeline(rhi,shader_dir,&raster,&sdr_pipeline)||
       !check_result(rhi_create_buffer(rhi,&buffer,&data.vertices),"buffer")||
       !check_result(rhi_create_sampler(rhi,&sampler,&data.sampler),"sampler"))goto done;
    data.image=hdr_color;
    for(unsigned i=0;i<3;++i){
        if(!check_result(rhi_begin_frame(rhi),"frame")||!check_result(rhi_begin_target(rhi,hdr,clear),"HDR pass")||
           rhi_set_pipeline(rhi,sdr_pipeline)!=RHI_ERROR_INVALID_STATE||
           !check_result(rhi_set_pipeline(rhi,hdr_pipeline),"HDR bind")||
           !check_result(rhi_draw(rhi,3,0),"HDR draw")||!check_result(rhi_end_target(rhi),"HDR end")||
           !check_result(rhi_begin_target(rhi,sdr,clear),"SDR pass")||
           rhi_set_pipeline(rhi,hdr_pipeline)!=RHI_ERROR_INVALID_STATE||
           !draw_texture(rhi,sdr_pipeline,data)||!check_result(rhi_end_target(rhi),"SDR end")||
           !check_result(rhi_begin_pass(rhi,&pass),"window")||!check_result(rhi_end_pass(rhi),"window end")||
           !check_result(rhi_end_frame(rhi),"end frame"))goto done;
    }
    enum{HDR_PITCH=TARGET_WIDTH*8+16};
    uint8_t bytes[HDR_PITCH*TARGET_HEIGHT];memset(bytes,0xa5,sizeof bytes);
    rhi_target_readback_desc_t rb={bytes,sizeof bytes,TARGET_WIDTH*4};
    if(rhi_target_readback(rhi,hdr,&rb)!=RHI_ERROR_INVALID_ARGUMENT)goto done;
    rb.row_pitch=HDR_PITCH;rb.size=sizeof(bytes)-1;
    if(rhi_target_readback(rhi,hdr,&rb)!=RHI_ERROR_LIMIT)goto done;
    rb.size=sizeof bytes;
    if(!check_result(rhi_target_readback(rhi,hdr,&rb),"HDR readback"))goto done;
    uint16_t center[4];memcpy(center,bytes+(TARGET_HEIGHT/2)*HDR_PITCH+(TARGET_WIDTH/2)*8,8);
    if(center[0]!=0x4400||center[1]!=0x3800||center[2]!=0x3400||center[3]!=0x3c00||
       bytes[TARGET_WIDTH*8]!=0xa5)goto done;
    uint8_t pixel[4],edge[4];
    if(!sample_result(rhi,sdr,pixel,edge)||pixel[0]!=255||pixel[1]<187||pixel[1]>189||pixel[2]<136||pixel[2]>138)goto done;
    if(!check_result(rhi_destroy_target(rhi,hdr),"HDR retire")||rhi_target_texture(rhi,hdr)||
       rhi_destroy_texture(rhi,hdr_color)!=RHI_ERROR_INVALID_HANDLE)goto done;
    printf("HDR preserved 4.0,0.5,0.25,1.0; SDR sample %u,%u,%u; bindless=%u; validation=%s\n",
      pixel[0],pixel[1],pixel[2],rhi_is_bindless(rhi),log.validation_unavailable?"unavailable":"enabled");
    result=EXIT_SUCCESS;
done:
    rhi_shutdown(rhi);if(window)glfwDestroyWindow(window);glfwTerminate();return log.validation_error||log.validation_unavailable?EXIT_FAILURE:result;
}
