#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#define _DEFAULT_SOURCE
#include <sys/mman.h>
#include <unistd.h>
#endif
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "hue_capture.c"

#include <assert.h>
#include <string.h>

typedef struct probe {
    uint32_t target_created;
    uint32_t target_destroyed;
    uint32_t target_begun;
    uint32_t target_ended;
    uint32_t readback_calls;
    uint32_t texture;
} probe_t;

static rhi_result_t init_backend(const rhi_device_desc_t *desc, void **out)
{
    *out = desc->backend_user;
    return RHI_OK;
}
static void shutdown_backend(void *state) { (void)state; }
static uint32_t is_bindless(const void *state) { (void)state; return 1; }
static rhi_result_t create_buffer(void *s, const rhi_buffer_desc_t *d, rhi_buffer_t *o)
{ (void)s; (void)d; *o = 1; return RHI_OK; }
static rhi_result_t create_texture(void *s, const rhi_texture_desc_t *d, rhi_texture_t *o)
{ (void)s; (void)d; *o = 2; return RHI_OK; }
static rhi_result_t create_sampler(void *s, const rhi_sampler_desc_t *d, rhi_sampler_t *o)
{ (void)s; (void)d; *o = 3; return RHI_OK; }
static rhi_result_t create_pipeline(void *s, const rhi_pipeline_desc_t *d, rhi_pipeline_t *o)
{ (void)s; (void)d; *o = 4; return RHI_OK; }
static rhi_result_t destroy_resource(void *s, uint32_t h)
{ (void)s; (void)h; return RHI_OK; }
static rhi_result_t upload_buffer(void *s, const void *d, size_t n, rhi_buffer_t *o)
{ (void)s; (void)d; (void)n; *o = 5; return RHI_OK; }
static rhi_result_t begin_frame(void *s) { (void)s; return RHI_OK; }
static rhi_result_t begin_pass(void *s, const rhi_pass_desc_t *d)
{ (void)s; (void)d; return RHI_OK; }
static rhi_result_t set_pipeline(void *s, rhi_pipeline_t p)
{ (void)s; (void)p; return RHI_OK; }
static rhi_result_t push_constants(void *s, const void *d, uint32_t n)
{ (void)s; (void)d; (void)n; return RHI_OK; }
static rhi_result_t draw(void *s, uint32_t n, uint32_t f)
{ (void)s; (void)n; (void)f; return RHI_OK; }
static rhi_result_t end_pass(void *s) { (void)s; return RHI_OK; }
static rhi_result_t end_frame(void *s) { (void)s; return RHI_OK; }

static rhi_result_t target_create(void *state, const rhi_target_desc_t *desc,
                                  rhi_target_t *target, rhi_texture_t *texture)
{
    probe_t *probe = state;
    assert(desc->width == 32 && desc->height == 16);
    ++probe->target_created;
    probe->texture = 27;
    *target = 11;
    *texture = probe->texture;
    return RHI_OK;
}
static rhi_result_t target_destroy(void *state, rhi_target_t target)
{
    probe_t *probe = state;
    assert(target == 11);
    ++probe->target_destroyed;
    return RHI_OK;
}
static rhi_result_t target_begin(void *state, rhi_target_t target, const float clear[4])
{
    probe_t *probe = state;
    assert(target == 11 && clear[3] == 1.0f);
    ++probe->target_begun;
    return RHI_OK;
}
static rhi_result_t target_end(void *state)
{
    probe_t *probe = state;
    ++probe->target_ended;
    return RHI_OK;
}
static rhi_result_t target_readback(void *state, rhi_target_t target,
                                    rhi_target_readback_desc_t *desc)
{
    probe_t *probe = state;
    assert(target == 11 && desc->size >= 4 && desc->row_pitch >= 4);
    memset(desc->pixels, 0x7f, desc->size);
    ++probe->readback_calls;
    return RHI_OK;
}
static rhi_texture_t target_texture(const void *state, rhi_target_t target)
{
    const probe_t *probe = state;
    return target == 11 ? probe->texture : 0;
}

static const rhi_backend_ext_t backend = {
    .core = {
        .abi_version = RHI_BACKEND_EXT_ABI_VERSION,
        .init = init_backend,
        .shutdown = shutdown_backend,
        .is_bindless = is_bindless,
        .create_buffer = create_buffer,
        .create_texture = create_texture,
        .create_sampler = create_sampler,
        .create_pipeline = create_pipeline,
        .destroy_buffer = destroy_resource,
        .destroy_texture = destroy_resource,
        .destroy_sampler = destroy_resource,
        .destroy_pipeline = destroy_resource,
        .upload_buffer = upload_buffer,
        .begin_frame = begin_frame,
        .begin_pass = begin_pass,
        .set_pipeline = set_pipeline,
        .push_constants = push_constants,
        .draw = draw,
        .end_pass = end_pass,
        .end_frame = end_frame
    },
    .targets = &(const rhi_target_backend_t){
        RHI_TARGET_BACKEND_LEGACY_ABI_VERSION, target_create, target_destroy,
        target_begin, target_end, target_readback, target_texture, NULL, NULL, NULL, NULL
    }
};

/* ABI and dispatch validation only, not actual native GPU support. */
static unsigned format_calls, cap_calls, r8_calls, raster_calls, r8_readbacks;
static uint32_t r8_enabled = 1;
static uint32_t advanced_caps(const void *state)
{ (void)state; ++cap_calls; return r8_enabled ? RHI_TARGET_CAP_R8_COLOR_ONLY : 0u; }
static uint32_t advanced_format(const void *state, rhi_target_t target)
{
    (void)state; ++format_calls;
    return target == 12 ? RHI_TARGET_FORMAT_R8_UNORM :
           target == 11 ? RHI_TARGET_FORMAT_RGBA8_SRGB : UINT32_MAX;
}
static rhi_result_t advanced_create(void *state,const rhi_target_desc_t *d,
                                    rhi_target_t *target,rhi_texture_t *image)
{
    if (d->color_format != RHI_TARGET_FORMAT_R8_UNORM)
        return target_create(state,d,target,image);
    ++r8_calls;
    assert(d->width == 5 && d->height == 3 && d->sampled == 1);
    *target=12; *image=28; return RHI_OK;
}
static rhi_result_t advanced_readback(void *state,rhi_target_t target,rhi_target_readback_desc_t *d)
{
    if (target != 12) return target_readback(state,target,d);
    ++r8_readbacks;
    if (d->row_pitch < 5 || d->size < d->row_pitch*3u) return RHI_ERROR_INVALID_ARGUMENT;
    for (uint32_t y=0;y<3;++y) memset((uint8_t *)d->pixels+y*d->row_pitch,0x80,5);
    return RHI_OK;
}
static rhi_result_t advanced_depth(void *state,const rhi_target_desc_t *d,
                                   rhi_target_t *target,rhi_texture_t *image,rhi_texture_t *depth)
{
    rhi_result_t result=target_create(state,d,target,image);
    *depth=29; return result;
}
static rhi_result_t advanced_raster(void *state,const rhi_pipeline_desc_t *d,
                                   const rhi_raster_state_t *r,uint32_t format,rhi_pipeline_t *out)
{
    (void)state;(void)d;
    assert(format==RHI_TARGET_FORMAT_R8_UNORM&&r->depth_compare==RHI_DEPTH_OFF&&!r->depth_write);
    ++raster_calls;*out=4;return RHI_OK;
}
static void advanced_abi(void)
{
    size_t page;char *mem;
#if defined(_WIN32)
    SYSTEM_INFO sys;DWORD protection;GetSystemInfo(&sys);page=sys.dwPageSize;
    mem=VirtualAlloc(NULL,2*page,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);
    assert(mem&&VirtualProtect(mem+page,page,PAGE_NOACCESS,&protection));
#else
    long n=sysconf(_SC_PAGESIZE);assert(n>0);page=(size_t)n;
    mem=mmap(NULL,2*page,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANON,-1,0);
    assert(mem!=MAP_FAILED&&!mprotect(mem+page,page,PROT_NONE));
#endif
    rhi_backend_ext_t ext=backend;
    ext.core.abi_version=RHI_BACKEND_TARGET_FORMAT_ABI_VERSION;
    ext.create_target_raster_pipeline=advanced_raster;
    rhi_target_backend_t table={RHI_TARGET_BACKEND_COLOR_ONLY_ABI_VERSION,
        advanced_create,target_destroy,target_begin,target_end,advanced_readback,target_texture,
        advanced_depth,advanced_caps,advanced_format,NULL};
    const size_t sizes[]={0,offsetof(rhi_target_backend_t,create_with_depth),
                            offsetof(rhi_target_backend_t,capabilities),offsetof(rhi_target_backend_t,begin_pass)};
    const rhi_target_desc_t r8={5,3,1,RHI_TARGET_FORMAT_R8_UNORM};
    const rhi_target_desc_t rgba={32,16,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_raster_state_t raster={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    const rhi_pipeline_desc_t pipeline={0};
    probe_t probe={0};
    rhi_device_desc_t device={0};device.backend=&ext.core;device.backend_user=&probe;
    uint8_t pixels[21];memset(pixels,0xa5,sizeof pixels);
    rhi_target_readback_desc_t read={pixels,sizeof pixels,7};
    for (uint32_t v=1;v<=3;++v) {
        table.abi_version=v;void *slot=mem+page-sizes[v];memcpy(slot,&table,sizes[v]);ext.targets=slot;
        rhi_t *r=NULL;assert(rhi_init(&device,&r)==RHI_OK);
        assert(rhi_target_capabilities(r)==(v==3?(uint32_t)RHI_TARGET_CAP_R8_COLOR_ONLY:0u));
        rhi_target_t target=99;rhi_texture_t image=99,depth=99;rhi_pipeline_t p=99;
        assert(rhi_create_target(r,&r8,&target,&image)==(v==3?RHI_OK:RHI_ERROR_UNSUPPORTED));
        assert(target==(v==3?12u:0u)&&image==(v==3?28u:0u));
        assert(rhi_create_target_raster_pipeline(r,&pipeline,&raster,RHI_TARGET_FORMAT_R8_UNORM,&p)==
               (v==3?RHI_OK:RHI_ERROR_UNSUPPORTED)&&p==(v==3?4u:0u));
        assert(rhi_create_target_with_depth(r,&r8,&target,&image,&depth)!=RHI_OK&&!target&&!image&&!depth);
        assert(rhi_target_readback(r,11,&read)==RHI_ERROR_INVALID_ARGUMENT);
        assert(rhi_target_readback(r,1234,&read)==RHI_ERROR_INVALID_ARGUMENT);
        assert(rhi_target_readback(r,12,&read)==(v==3?RHI_OK:RHI_ERROR_INVALID_ARGUMENT));
        assert(rhi_create_target(r,&rgba,&target,&image)==RHI_OK&&target==11&&image==27);
        assert(rhi_create_target_with_depth(r,&rgba,&target,&image,&depth)==
               (v==1?RHI_ERROR_UNSUPPORTED:RHI_OK));
        const rhi_target_pass_desc_t advanced={RHI_ATTACHMENT_OMIT,RHI_ATTACHMENT_CLEAR,{0},1.0f};
        assert(rhi_begin_frame(r)==RHI_OK);
        assert(rhi_begin_target_pass(r,11,&advanced)==RHI_ERROR_UNSUPPORTED);
        assert(rhi_end_frame(r)==RHI_OK);
        rhi_shutdown(r);
    }
    assert(r8_calls==1&&raster_calls==1&&r8_readbacks==1&&format_calls==3);
    for (uint32_t y=0;y<3;++y) for (uint32_t x=0;x<7;++x)
        assert(pixels[y*7+x]==(x<5?0x80:0xa5));
    uint32_t *unknown=(uint32_t *)(mem+page-sizeof(uint32_t));*unknown=5;ext.targets=(const void*)unknown;
    rhi_t *r=NULL;assert(rhi_init(&device,&r)==RHI_OK);
    assert(rhi_target_backend(r)==NULL&&rhi_target_capabilities(r)==0);
    rhi_shutdown(r);
    table.abi_version=3;ext.targets=&table;
    assert(rhi_init(&device,&r)==RHI_OK);
    unsigned before=cap_calls;
    table.color_format=NULL;assert(rhi_target_capabilities(r)==0&&cap_calls==before);
    table.color_format=advanced_format;table.capabilities=NULL;assert(rhi_target_capabilities(r)==0);
    table.capabilities=advanced_caps;table.readback=NULL;assert(rhi_target_capabilities(r)==0);
    table.readback=advanced_readback;ext.create_target_raster_pipeline=NULL;
    assert(rhi_target_capabilities(r)==0);
    ext.create_target_raster_pipeline=advanced_raster;r8_enabled=0;
    assert(rhi_target_capabilities(r)==0);
    rhi_target_t t=99;rhi_texture_t image=99;
    assert(rhi_create_target(r,&r8,&t,&image)==RHI_ERROR_UNSUPPORTED&&!t&&!image);
    r8_enabled=1;
    char path[96];
#if defined(_WIN32)
    snprintf(path,sizeof path,"hue-r8-capture-guard-%lu.bmp",(unsigned long)GetCurrentProcessId());
#else
    snprintf(path,sizeof path,"hue-r8-capture-guard-%lu.bmp",(unsigned long)getpid());
#endif
    FILE *file=fopen(path,"wbx");assert(file);
    assert(fwrite("KEEP",1,4,file)==4&&!fclose(file));
    assert(hue_render_capture_save_bmp(r,12,5,3,path)==RHI_ERROR_UNSUPPORTED);
    file=fopen(path,"rb");assert(file);
    char kept[4];assert(fread(kept,1,4,file)==4&&!memcmp(kept,"KEEP",4)&&fgetc(file)==EOF);
    assert(!fclose(file)&&!remove(path));
    raster.depth_compare=RHI_DEPTH_ALWAYS;rhi_pipeline_t p=99;
    assert(rhi_create_target_raster_pipeline(r,&pipeline,&raster,RHI_TARGET_FORMAT_R8_UNORM,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    raster.depth_compare=RHI_DEPTH_OFF;raster.depth_write=1;
    assert(rhi_create_target_raster_pipeline(r,&pipeline,&raster,RHI_TARGET_FORMAT_R8_UNORM,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    const rhi_target_desc_t oversize={UINT32_MAX,2,1,RHI_TARGET_FORMAT_R8_UNORM};
    assert(rhi_create_target(r,&oversize,&t,&image)==RHI_ERROR_LIMIT&&!t&&!image);
    read.row_pitch=0;assert(rhi_target_readback(r,12,&read)==RHI_ERROR_INVALID_ARGUMENT);
    assert(r8_calls==1&&raster_calls==1&&r8_readbacks==1);
    rhi_shutdown(r);
    /* Exact outer table prefixes 1-11, with complete nested v3. Only v7+
     * actually carries the format-specific raster callback. */
    const size_t outer_sizes[]={0,sizeof(rhi_backend_t),offsetof(rhi_backend_ext_t,texture_chain),
        offsetof(rhi_backend_ext_t,draw_indexed),offsetof(rhi_backend_ext_t,create_raster_pipeline),
        offsetof(rhi_backend_ext_t,update_buffer),offsetof(rhi_backend_ext_t,create_target_raster_pipeline),
        offsetof(rhi_backend_ext_t,spirv_file_reload),offsetof(rhi_backend_ext_t,cache_identity),
        offsetof(rhi_backend_ext_t,resident_compute),offsetof(rhi_backend_ext_t,compacted_draw),sizeof ext};
    for(uint32_t v=1;v<=11;++v){
        ext.core.abi_version=v;void *slot=mem+page-outer_sizes[v];memcpy(slot,&ext,outer_sizes[v]);
        device.backend=slot;assert(rhi_init(&device,&r)==RHI_OK);
        assert(rhi_target_capabilities(r)==(v>=7?(uint32_t)RHI_TARGET_CAP_R8_COLOR_ONLY:0u));
        rhi_shutdown(r);
    }
#if defined(_WIN32)
    assert(VirtualFree(mem,0,MEM_RELEASE));
#else
    assert(!munmap(mem,page*2));
#endif
}

/* v4 ABI mock: the actual provider, not the facade, proves whether a selected
 * target owns a compatible sampled D32 and whether contents were stored. */
static uint32_t features=7u,stored_color,stored_depth,stored_red,active_color,active_depth,active_red;
static unsigned attachment_calls,depth_pipeline_calls;
static uint32_t pass_caps(const void *state){(void)state;return features;}
static uint32_t pass_format(const void *state,rhi_target_t target){
    (void)state;
    if(target==11||target==13)return RHI_TARGET_FORMAT_RGBA8_SRGB;
    if(target==12)return RHI_TARGET_FORMAT_R8_UNORM;
    return UINT32_MAX;
}
static rhi_result_t pass_begin(void *state,rhi_target_t target,const rhi_target_pass_desc_t*desc){
    (void)state;++attachment_calls;
    if(target==13)return RHI_ERROR_UNSUPPORTED; /* no sampled D32 */
    if((desc->color_op==RHI_ATTACHMENT_LOAD&&!(target==12?stored_red:stored_color))||
       (desc->depth_op==RHI_ATTACHMENT_LOAD&&!stored_depth))return RHI_ERROR_INVALID_STATE;
    active_color=target==11&&desc->color_op!=RHI_ATTACHMENT_OMIT;
    active_red=target==12&&desc->color_op!=RHI_ATTACHMENT_OMIT;
    active_depth=desc->depth_op!=RHI_ATTACHMENT_OMIT;
    return RHI_OK;
}
static rhi_result_t pass_end(void *state){
    (void)state;stored_color|=active_color;stored_red|=active_red;stored_depth|=active_depth;
    active_color=active_red=active_depth=0;return RHI_OK;
}
static rhi_result_t pass_raster(void*s,const rhi_pipeline_desc_t*d,const rhi_raster_state_t*r,uint32_t format,rhi_pipeline_t*out){
    if(format!=RHI_TARGET_FORMAT_DEPTH_ONLY_D32)return advanced_raster(s,d,r,format,out);
    assert(d->vertex.fallback_spirv&&d->fragment.fallback_spirv&&r->depth_compare!=RHI_DEPTH_OFF&&r->blend_mode==RHI_BLEND_OPAQUE);
    ++depth_pipeline_calls;*out=31;return RHI_OK;
}
static void attachment_abi(void){
    size_t page;char *mem;
#if defined(_WIN32)
    SYSTEM_INFO sys;DWORD protection;GetSystemInfo(&sys);page=sys.dwPageSize;
    mem=VirtualAlloc(NULL,2*page,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);
    assert(mem&&VirtualProtect(mem+page,page,PAGE_NOACCESS,&protection));
#else
    long n=sysconf(_SC_PAGESIZE);assert(n>0);page=(size_t)n;
    mem=mmap(NULL,2*page,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANON,-1,0);
    assert(mem!=MAP_FAILED&&!mprotect(mem+page,page,PROT_NONE));
#endif
    rhi_target_backend_t table={RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION,
        advanced_create,target_destroy,target_begin,pass_end,advanced_readback,target_texture,
        advanced_depth,pass_caps,pass_format,pass_begin};
    rhi_backend_ext_t ext=backend;ext.core.abi_version=RHI_BACKEND_TARGET_FORMAT_ABI_VERSION;
    ext.create_target_raster_pipeline=pass_raster;
    void *guarded=mem+page-sizeof table;memcpy(guarded,&table,sizeof table);ext.targets=guarded;
    probe_t probe={0};rhi_device_desc_t device={0};device.backend=&ext.core;device.backend_user=&probe;
    rhi_t*r=NULL;assert(rhi_init(&device,&r)==RHI_OK);
    assert(rhi_target_capabilities(r)==7u&&rhi_target_color_format(r,11)==RHI_TARGET_FORMAT_RGBA8_SRGB);
    const uint32_t stage=0x07230203; /* mock only, never submitted to GPU */
    rhi_pipeline_desc_t p={0};p.vertex.fallback_spirv=&stage;p.vertex.fallback_size=sizeof stage;
    p.fragment.fallback_spirv=&stage;p.fragment.fallback_size=sizeof stage;
    rhi_raster_state_t rs={RHI_DEPTH_LESS,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t out=99;
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_OK&&out==31&&depth_pipeline_calls==1);
    rs.depth_compare=RHI_DEPTH_OFF;rs.depth_write=0;
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_ERROR_INVALID_ARGUMENT&&!out);
    rs.depth_compare=RHI_DEPTH_LESS;rs.depth_write=1;rs.blend_mode=RHI_BLEND_ADDITIVE;
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_ERROR_INVALID_ARGUMENT&&!out);
    rs.blend_mode=RHI_BLEND_OPAQUE;p.fragment.fallback_spirv=NULL;
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_ERROR_INVALID_ARGUMENT&&!out);
    p.fragment.fallback_spirv=&stage;features=RHI_TARGET_CAP_R8_COLOR_ONLY;
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_ERROR_UNSUPPORTED&&!out&&depth_pipeline_calls==1);
    features=7u;rhi_target_t t=99;rhi_texture_t image=99;
    const rhi_target_desc_t invalid={5,3,1,RHI_TARGET_FORMAT_DEPTH_ONLY_D32};
    assert(rhi_create_target(r,&invalid,&t,&image)==RHI_ERROR_INVALID_ARGUMENT&&!t&&!image);
    const rhi_target_pass_desc_t clear_depth={RHI_ATTACHMENT_OMIT,RHI_ATTACHMENT_CLEAR,{0},0.75f};
    assert(rhi_begin_target_pass(r,11,&clear_depth)==RHI_ERROR_INVALID_STATE&&attachment_calls==0);
    assert(rhi_begin_frame(r)==RHI_OK);
    rhi_target_pass_desc_t neg=clear_depth;neg.depth_op=RHI_ATTACHMENT_OMIT;
    assert(rhi_begin_target_pass(r,11,&neg)==RHI_ERROR_INVALID_ARGUMENT);
    neg.depth_op=9;assert(rhi_begin_target_pass(r,11,&neg)==RHI_ERROR_INVALID_ARGUMENT);
    neg=clear_depth;neg.depth_clear=1.1f;assert(rhi_begin_target_pass(r,11,&neg)==RHI_ERROR_INVALID_ARGUMENT);
    assert(rhi_begin_target_pass(r,12,&clear_depth)==RHI_ERROR_INVALID_ARGUMENT);
    neg.color_op=RHI_ATTACHMENT_CLEAR;neg.depth_op=RHI_ATTACHMENT_OMIT;
    assert(rhi_begin_target_pass(r,11,&neg)==RHI_ERROR_INVALID_ARGUMENT);
    neg.color_clear[2]=-0.1f;assert(rhi_begin_target_pass(r,12,&neg)==RHI_ERROR_INVALID_ARGUMENT);
    assert(rhi_begin_target_pass(r,99,&clear_depth)==RHI_ERROR_INVALID_HANDLE&&attachment_calls==0);
    assert(rhi_begin_target_pass(r,13,&clear_depth)==RHI_ERROR_UNSUPPORTED&&attachment_calls==1);
    const rhi_target_pass_desc_t load_both={RHI_ATTACHMENT_LOAD,RHI_ATTACHMENT_LOAD,{0},0};
    assert(rhi_begin_target_pass(r,11,&load_both)==RHI_ERROR_INVALID_STATE&&attachment_calls==2);
    assert(rhi_begin_target_pass(r,11,&clear_depth)==RHI_OK&&attachment_calls==3);
    assert(rhi_begin_target_pass(r,11,&clear_depth)==RHI_ERROR_INVALID_STATE);
    assert(rhi_end_pass(r)==RHI_ERROR_INVALID_STATE);
    assert(rhi_end_target(r)==RHI_OK&&stored_depth&&!stored_color);
    assert(rhi_begin_target_pass(r,11,&load_both)==RHI_ERROR_INVALID_STATE);
    const rhi_target_pass_desc_t color_clear={RHI_ATTACHMENT_CLEAR,RHI_ATTACHMENT_OMIT,{0.5f,0,0,1},0};
    const rhi_target_pass_desc_t color_load={RHI_ATTACHMENT_LOAD,RHI_ATTACHMENT_OMIT,{0},0};
    assert(rhi_begin_target_pass(r,12,&color_load)==RHI_ERROR_INVALID_STATE);
    assert(rhi_begin_target_pass(r,12,&color_clear)==RHI_OK&&rhi_end_target(r)==RHI_OK&&stored_red&&!stored_color);
    const rhi_target_pass_desc_t preserve_depth={RHI_ATTACHMENT_CLEAR,RHI_ATTACHMENT_LOAD,{0,0,0,1},0};
    assert(rhi_begin_target_pass(r,11,&preserve_depth)==RHI_OK&&rhi_end_target(r)==RHI_OK&&stored_depth&&stored_color);
    assert(rhi_begin_target_pass(r,11,&load_both)==RHI_OK&&rhi_end_target(r)==RHI_OK);
    assert(rhi_begin_target_pass(r,12,&color_load)==RHI_OK&&rhi_end_target(r)==RHI_OK);
    unsigned before=attachment_calls;features=RHI_TARGET_CAP_DEPTH_ONLY_D32;
    assert(rhi_begin_target_pass(r,11,&preserve_depth)==RHI_ERROR_UNSUPPORTED&&attachment_calls==before);
    assert(rhi_begin_target_pass(r,11,&clear_depth)==RHI_OK&&rhi_end_target(r)==RHI_OK);
    assert(rhi_end_frame(r)==RHI_OK);
    ext.targets=&table;features=7u;table.begin_pass=NULL;
    assert(rhi_target_capabilities(r)==RHI_TARGET_CAP_R8_COLOR_ONLY);
    table.begin_pass=pass_begin;table.create_with_depth=NULL;
    assert(rhi_target_capabilities(r)==(RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_LOAD_PRESERVE));
    assert(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&out)==RHI_ERROR_UNSUPPORTED&&!out&&depth_pipeline_calls==1);
    rhi_shutdown(r);
#if defined(_WIN32)
    assert(VirtualFree(mem,0,MEM_RELEASE));
#else
    assert(!munmap(mem,page*2));
#endif
}

int main(void)
{
    probe_t probe = {0};
    rhi_device_desc_t desc = {0};
    rhi_t *rhi = NULL;
    rhi_target_desc_t target_desc = {32, 16, 1, RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t target = 0;
    rhi_texture_t texture = 0;
    uint8_t pixels[64] = {0};
    const float clear[4] = {0, 0, 0, 1};
    desc.backend = &backend.core;
    desc.backend_user = &probe;
    assert(rhi_init(&desc, &rhi) == RHI_OK);
    { rhi_texture_t depth=99; target=99; texture=99;
      assert(rhi_create_target_with_depth(rhi, &target_desc, &target, &texture, &depth) == RHI_ERROR_UNSUPPORTED);
      assert(!target && !texture && !depth); }
    assert(rhi_create_target(rhi, &target_desc, &target, &texture) == RHI_OK);
    assert(target == 11 && texture == 27 && probe.target_created == 1);
    assert(rhi_begin_target(rhi, target, clear) == RHI_ERROR_INVALID_STATE);
    assert(rhi_begin_frame(rhi) == RHI_OK);
    assert(rhi_begin_target(rhi, target, clear) == RHI_OK);
    assert(rhi_end_pass(rhi) == RHI_ERROR_INVALID_STATE);
    assert(rhi_set_pipeline(rhi, 4) == RHI_OK);
    assert(rhi_end_target(rhi) == RHI_OK);
    assert(rhi_end_frame(rhi) == RHI_OK);
    assert(rhi_target_texture(rhi, target) == texture);
    assert(rhi_target_readback(rhi, target,
                               &(rhi_target_readback_desc_t){pixels, sizeof pixels, 15}) ==
           RHI_ERROR_INVALID_ARGUMENT);
    assert(rhi_target_readback(rhi, target, &(rhi_target_readback_desc_t){pixels, sizeof pixels, 16}) == RHI_OK);
    assert(pixels[0] == 0x7f && probe.readback_calls == 1);
    assert(rhi_destroy_target(rhi, target) == RHI_OK);
    assert(probe.target_destroyed == 1);
    rhi_shutdown(rhi);
    advanced_abi();
    attachment_abi();
    return 0;
}
