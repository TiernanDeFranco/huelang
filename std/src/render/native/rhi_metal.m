#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import "metal_frame_ring.h"
#include "rhi_metal.h"
#include "rhi_texture_chain.h"
#include <stdatomic.h>
#include <string.h>
#include <stdlib.h>
#include <math.h>

#define METAL_UPLOAD_CAPACITY (1024u*1024u)
#define METAL_UPLOAD_MAX_BYTES (16u*1024u*1024u)
#define METAL_BUFFER_HEAP 512u
#define METAL_TEXTURE_HEAP 256u
#define METAL_SAMPLER_HEAP 128u
/* Independent resource pools. The three shader descriptor arrays already
 * use separate low-index namespaces; opaque objects use disjoint high
 * indices and can never be resolved as shader descriptors. */
#define METAL_PERSISTENT_BUFFERS 256u
#define METAL_TRANSIENT_BUFFERS (METAL_BUFFER_HEAP-METAL_PERSISTENT_BUFFERS)
#define METAL_DIRECT_SAMPLERS 256u
#define METAL_PIPELINES 256u
#define METAL_TARGETS 256u
#define METAL_COMPUTES 256u
#define METAL_PIPELINE_HANDLE_BASE METAL_BUFFER_HEAP
#define METAL_TARGET_HANDLE_BASE (METAL_PIPELINE_HANDLE_BASE+METAL_PIPELINES)
#define METAL_COMPUTE_HANDLE_BASE (METAL_TARGET_HANDLE_BASE+METAL_TARGETS)
#define METAL_GENERATION_SLOTS (METAL_COMPUTE_HANDLE_BASE+METAL_COMPUTES)
#define METAL_TEXTURE_ROW_BASE METAL_BUFFER_HEAP
#define METAL_SAMPLER_ROW_BASE (METAL_TEXTURE_ROW_BASE+METAL_TEXTURE_HEAP)
#define METAL_SHADER_ROWS (METAL_SAMPLER_ROW_BASE+METAL_DIRECT_SAMPLERS)
#define METAL_PIPELINE_ROW_BASE METAL_SHADER_ROWS
#define METAL_TARGET_ROW_BASE (METAL_PIPELINE_ROW_BASE+METAL_PIPELINES)
#define METAL_COMPUTE_ROW_BASE (METAL_TARGET_ROW_BASE+METAL_TARGETS)
#define METAL_ROW_COUNT (METAL_COMPUTE_ROW_BASE+METAL_COMPUTES)
#define METAL_HEAP_BYTES (METAL_BUFFER_HEAP*8+METAL_TEXTURE_HEAP*8+METAL_SAMPLER_HEAP*8+METAL_BUFFER_HEAP*4)
#define METAL_COMPUTE_GROUPS 65535u
#define METAL_COMPUTE_WIDTH 256u
#define METAL_COMPUTE_ELEMENTS (16u*1024u*1024u)
enum { METAL_BUFFER=1, METAL_TEXTURE, METAL_SAMPLER, METAL_PIPELINE, METAL_TARGET, METAL_COMPUTE };
typedef struct { uint32_t handle_base, row_base, count; } MetalPool;
static const MetalPool pools[]={
    [METAL_BUFFER]={0,0,METAL_BUFFER_HEAP},
    [METAL_TEXTURE]={0,METAL_TEXTURE_ROW_BASE,METAL_TEXTURE_HEAP},
    [METAL_SAMPLER]={0,METAL_SAMPLER_ROW_BASE,METAL_DIRECT_SAMPLERS},
    [METAL_PIPELINE]={METAL_PIPELINE_HANDLE_BASE,METAL_PIPELINE_ROW_BASE,METAL_PIPELINES},
    [METAL_TARGET]={METAL_TARGET_HANDLE_BASE,METAL_TARGET_ROW_BASE,METAL_TARGETS},
    [METAL_COMPUTE]={METAL_COMPUTE_HANDLE_BASE,METAL_COMPUTE_ROW_BASE,METAL_COMPUTES},
};
typedef struct {
    id object;
    id<MTLRenderPipelineState> window_pipeline;
    id<MTLDepthStencilState> depth_state;
    id<MTLTexture> depth;
    id<MTLBuffer> compute_input,compute_output;
    uint32_t compute_width,compute_capacity;
    uint32_t depth_texture, cull, winding;
    MTLPixelFormat color_format;
    id<MTLCommandBuffer> written, depth_written; /* exact per-attachment latest producers */
    id<MTLCommandBuffer> last_use; /* latest encoded buffer read/write */
    uint32_t handle, kind, transient, target_texture;
    size_t bytes, offset;
    uint32_t push_size, count, sizes_count, bindless;
    rhi_auto_bind_t bindings[RHI_MAX_AUTO_BIND];
    uint32_t minima[RHI_MAX_AUTO_BIND];
    uint8_t sizes_slots[RHI_MAX_AUTO_BIND];
} MetalResource;
@interface HueMetalPresentedCounter : NSObject { @public _Atomic uint64_t count; }
@end
@implementation HueMetalPresentedCounter
@end
typedef struct {
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    HueMetalFrameRing *ring;
    id<MTLCommandBuffer> command, last;
    id<MTLRenderCommandEncoder> encoder;
    NSWindow *window;
    NSView *view;
    CAMetalLayer *layer;
    CALayer *host_layer;
    BOOL original_wants_layer;
    id<CAMetalDrawable> drawable;
    id<MTLTexture> window_depth;
    rhi_metal_surface_t surface;
    HueMetalPresentedCounter *present_counter;
    uint32_t window_pass, presented, tier2, heap_bound;
    uint32_t next_upload;
    uint64_t direct_update_bytes, ordered_update_bytes;
    HueMetalFrameSpan heap;
    NSMutableArray *indirect_resident;
    uint8_t retained[METAL_SHADER_ROWS],resident_pass[METAL_SHADER_ROWS];
    uint32_t live_rows[(METAL_ROW_COUNT+31u)/32u];
    MetalResource rows[METAL_ROW_COUNT];
    MetalResource *pipeline;
    uint32_t target, target_color, pushed;
    unsigned char payload[RHI_MAX_PUSH_CONSTANTS];
} MetalState;
/* The shader-visible lower 12 bits remain the actual per-kind descriptor
 * index. Generations are globally unique per numeric index across devices
 * AND kinds, so overlapping buffer/texture/sampler indices cannot alias a
 * full handle. Opaque kinds have disjoint indices outside the shader tables.
 * The high reservation bit is internal, never emitted in a handle. */
#define METAL_GENERATION_MAX (UINT32_MAX >> 12)
#define METAL_GENERATION_RESERVED UINT32_C(0x80000000)
_Static_assert(METAL_GENERATION_SLOTS<=RHI_HANDLE_SLOT_MASK+1 &&
    METAL_TEXTURE_HEAP<=METAL_BUFFER_HEAP && METAL_DIRECT_SAMPLERS<=METAL_BUFFER_HEAP &&
    METAL_SAMPLER_HEAP<=METAL_DIRECT_SAMPLERS && METAL_SHADER_ROWS%32u==0,
    "Metal descriptor handle range");
static _Atomic uint32_t generations[METAL_GENERATION_SLOTS];
typedef struct {
    uint32_t slot, previous, row, kind;
    uint32_t *cursor;
    uint32_t cursor_next;
} MetalSlot;
static uint32_t pool_count(const MetalState*s,uint32_t kind){
    return kind==METAL_SAMPLER&&s->tier2?METAL_SAMPLER_HEAP:pools[kind].count;
}
static MetalResource *lookup(MetalState *s,uint32_t handle,uint32_t kind) {
    if(!handle||kind<METAL_BUFFER||kind>METAL_COMPUTE)return NULL;
    uint32_t slot=handle&RHI_HANDLE_SLOT_MASK;
    const MetalPool*p=&pools[kind];
    if(slot<p->handle_base||slot-p->handle_base>=pool_count(s,kind))return NULL;
    MetalResource*r=&s->rows[p->row_base+slot-p->handle_base];
    return r->handle==handle&&r->kind==kind?r:NULL;
}
static BOOL reserve_range(MetalState*s,uint32_t kind,uint32_t begin,uint32_t count,uint32_t*cursor,MetalSlot*out){
    if(kind<METAL_BUFFER||kind>METAL_COMPUTE)return NO;
    const MetalPool*p=&pools[kind];
    uint32_t capacity=pool_count(s,kind);
    if(!count||begin<p->handle_base||count>capacity||begin-p->handle_base>capacity-count)return NO;
    uint32_t first=cursor?*cursor:0;
    if(first>=count)return NO;
    for(uint32_t n=0;n<count;++n){
        uint32_t relative=(first+n)%count,i=begin+relative;
        uint32_t row=p->row_base+i-p->handle_base;
        if(s->rows[row].handle)continue;
        uint32_t previous=atomic_load_explicit(&generations[i],memory_order_relaxed);
        if(previous>=METAL_GENERATION_MAX)continue; /* exhausted or reserved */
        // A distinct device or kind may claim this numeric index. Skip a
        // contested index instead of waiting on another allocation.
        if(!atomic_compare_exchange_strong_explicit(&generations[i],&previous,
            previous|METAL_GENERATION_RESERVED,memory_order_relaxed,memory_order_relaxed))continue;
        *out=(MetalSlot){i,previous,row,kind,cursor,(relative+1)%count};return YES;
    }
    return NO;
}
static BOOL reserve_slot(MetalState*s,uint32_t kind,BOOL transient,MetalSlot*out){
    if(kind<METAL_BUFFER||kind>METAL_COMPUTE)return NO;
    if(kind==METAL_BUFFER){
        // The direct and native artifacts both use the existing 512-entry
        // buffer table. Retire the transient half every frame; persistent
        // buffers cannot starve these slots or be overwritten by uploads.
        if(transient)return reserve_range(s,kind,METAL_PERSISTENT_BUFFERS,METAL_TRANSIENT_BUFFERS,&s->next_upload,out);
        return reserve_range(s,kind,0,METAL_PERSISTENT_BUFFERS,NULL,out);
    }
    return reserve_range(s,kind,pools[kind].handle_base,pool_count(s,kind),NULL,out);
}
static void cancel_slot(const MetalSlot*slot){
    atomic_store_explicit(&generations[slot->slot],slot->previous,memory_order_relaxed);
}
static MetalResource *publish_slot(MetalState*s,const MetalSlot*slot,id object,uint32_t*out){
    uint32_t next=slot->previous+1;
    MetalResource*r=&s->rows[slot->row];
    r->handle=(next<<12)|slot->slot;r->kind=slot->kind;r->object=[object retain];*out=r->handle;
    s->live_rows[slot->row/32u]|=1u<<(slot->row%32u);
    if(slot->cursor)*slot->cursor=slot->cursor_next;
    atomic_store_explicit(&generations[slot->slot],next,memory_order_relaxed);return r;
}
static MetalResource *reserve(MetalState *s,uint32_t kind,id object,uint32_t *out) {
    MetalSlot slot;if(!object||!reserve_slot(s,kind,NO,&slot))return NULL;
    return publish_slot(s,&slot,object,out);
}
static void release_row(MetalState*s,MetalResource *r) {
    if(!r||!r->handle)return;
    uint32_t row=(uint32_t)(r-s->rows);
    s->live_rows[row/32u]&=~(1u<<(row%32u));
    [r->written release];[r->depth_written release];[r->last_use release];[r->compute_input release];[r->compute_output release];[r->depth_state release];[r->depth release];[r->window_pipeline release];[r->object release];memset(r,0,sizeof(*r));
}
static rhi_result_t remove_kind(void *state,uint32_t h,uint32_t kind) {
    MetalState*s=state;MetalResource *r=lookup(s,h,kind);
    if(!r||r->transient||r->target_texture)return RHI_ERROR_INVALID_HANDLE;
    release_row(s,r);return RHI_OK;
}
static rhi_result_t wait_last(MetalState *s) {
    if(!s->last)return RHI_OK;
    [s->last waitUntilCompleted];
    rhi_result_t result=s->last.status==MTLCommandBufferStatusCompleted?RHI_OK:RHI_ERROR_BACKEND;
    [s->last release];s->last=nil;return result;
}
static void metal_shutdown(void *state) {
    MetalState *s=state;if(!s)return;
    if(s->encoder){[s->encoder endEncoding];[s->encoder release];}
    if(s->command)hue_metal_frame_cancel(s->ring);
    wait_last(s);hue_metal_frame_ring_destroy(s->ring);
    for(uint32_t i=0;i<METAL_ROW_COUNT;++i)release_row(s,&s->rows[i]);
    [s->drawable release];[s->window_depth release];[s->indirect_resident release];[s->present_counter release];
    [s->layer removeFromSuperlayer];
    // Only undo our own layer-backed transition. If another owner changed
    // the view layer, do not replace or disable it.
    if(s->view&&!s->original_wants_layer&&s->view.layer==s->host_layer&&!s->host_layer.sublayers.count)
        s->view.wantsLayer=NO;
    [s->host_layer release];[s->layer release];[s->view release];[s->window release];
    [s->queue release];[s->device release];free(s);
}
static rhi_result_t init(const rhi_device_desc_t *d,void **out) {
    *out=NULL;
    if(d->surface.create||d->surface.extent||d->surface.win32_hwnd||d->surface.win32_hinstance||d->surface.extension_count)return RHI_ERROR_UNSUPPORTED;
    const rhi_metal_surface_t *surface=d->backend_user;
    if(surface&&(surface->abi_version!=RHI_METAL_SURFACE_ABI_VERSION||![NSThread isMainThread]||!surface->window||(surface->readable_drawables>1||surface->track_presentations>1)))return RHI_ERROR_INVALID_ARGUMENT;
    MetalState *s=calloc(1,sizeof(*s));if(!s)return RHI_ERROR_OUT_OF_MEMORY;
    s->device=MTLCreateSystemDefaultDevice();
    if(!s->device||!s->device.hasUnifiedMemory){metal_shutdown(s);return RHI_ERROR_UNSUPPORTED;}
    if(@available(macOS 13.0,*))
        s->tier2=!d->force_bindful_fallback&&s->device.argumentBuffersSupport==MTLArgumentBuffersTier2;
    s->queue=[s->device newCommandQueue];
    s->ring=hue_metal_frame_ring_create(s->device,s->queue,METAL_UPLOAD_CAPACITY,3);
    if(!s->ring){metal_shutdown(s);return RHI_ERROR_OUT_OF_MEMORY;}
    if(surface){
        s->surface=*surface;s->window=[(NSWindow*)surface->window retain];
        if(surface->track_presentations){s->present_counter=[HueMetalPresentedCounter new];atomic_init(&s->present_counter->count,0);}
        s->view=[s->window.contentView retain];
        if(!s->view){metal_shutdown(s);return RHI_ERROR_INVALID_ARGUMENT;}
        s->original_wants_layer=s->view.wantsLayer;
        s->view.wantsLayer=YES;
        s->host_layer=[s->view.layer retain];
        s->layer=[[CAMetalLayer alloc] init];
        if(!s->host_layer||!s->layer){metal_shutdown(s);return RHI_ERROR_BACKEND;}
        s->layer.device=s->device;
        s->layer.pixelFormat=MTLPixelFormatBGRA8Unorm_sRGB;
        CGColorSpaceRef color_space=[NSColorSpace sRGBColorSpace].CGColorSpace;
        if(!color_space){metal_shutdown(s);return RHI_ERROR_BACKEND;}
        s->layer.colorspace=color_space;
        s->layer.framebufferOnly=!surface->readable_drawables;
        s->layer.maximumDrawableCount=3;
        s->layer.allowsNextDrawableTimeout=YES;
        [s->host_layer addSublayer:s->layer];
        [CATransaction flush];
    }
    *out=s;return RHI_OK;
}
static uint32_t bindless(const void *s){return ((const MetalState*)s)->tier2;}
static rhi_result_t create_buffer(void *state,const rhi_buffer_desc_t *d,rhi_buffer_t *out) {
    MetalState *s=state;if(d->size>s->device.maxBufferLength||d->size>UINT32_MAX)return RHI_ERROR_LIMIT;
    id<MTLBuffer> b=[s->device newBufferWithLength:d->size options:MTLResourceStorageModeShared];
    if(!b)return RHI_ERROR_OUT_OF_MEMORY;
    if(d->data)memcpy(b.contents,d->data,d->size);else memset(b.contents,0,d->size);
    MetalResource *r=reserve(s,METAL_BUFFER,b,out);[b release];
    if(!r)return RHI_ERROR_LIMIT;
    r->bytes=d->size;return RHI_OK;
}
static MTLPixelFormat target_format(uint32_t format){
    switch(format){
    case RHI_TARGET_FORMAT_RGBA8_UNORM:return MTLPixelFormatRGBA8Unorm;
    case RHI_TARGET_FORMAT_RGBA8_SRGB:return MTLPixelFormatRGBA8Unorm_sRGB;
    case RHI_TARGET_FORMAT_RGBA16_FLOAT:return MTLPixelFormatRGBA16Float;
    default:return MTLPixelFormatInvalid;
    }
}
static size_t color_bytes(MTLPixelFormat format){return format==MTLPixelFormatRGBA16Float?8u:4u;}
static rhi_result_t texture_new(MetalState *s,uint32_t w,uint32_t h,MTLPixelFormat format,MTLTextureUsage usage,id<MTLTexture> *out) {
    if(w>16384||h>16384||(uint64_t)w*h>RHI_TARGET_MAX_READBACK_BYTES/color_bytes(format))return RHI_ERROR_LIMIT;
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format width:w height:h mipmapped:NO];
    d.usage=usage;d.storageMode=MTLStorageModeShared;
    *out=[s->device newTextureWithDescriptor:d];return *out?RHI_OK:RHI_ERROR_OUT_OF_MEMORY;
}
static BOOL bc_supported(const MetalState*s){
    if(@available(macOS 11.0,*))return s->device.supportsBCTextureCompression;
    return NO;
}
static rhi_result_t texture_chain(void *state,uint32_t w,uint32_t h,uint32_t format,uint32_t levels,const void*data,size_t size,rhi_texture_t*out){@autoreleasepool{
    MetalState*s=state;*out=0;
    rhi_texture_level_t layout[RHI_MAX_TEXTURE_LEVELS];size_t required=0;
    rhi_result_t res=rhi_texture_chain_layout(w,h,format,levels,layout,&required);
    if(res)return res;
    if(!data||size!=required)return RHI_ERROR_INVALID_ARGUMENT;
    if(w>16384||h>16384||size>RHI_TARGET_MAX_READBACK_BYTES)return RHI_ERROR_LIMIT;
    BOOL bc=format==RHI_TEXTURE_BC1_SRGB||format==RHI_TEXTURE_BC3_SRGB;
    if(bc&&!bc_supported(s))return RHI_ERROR_UNSUPPORTED;
    static const MTLPixelFormat formats[]={MTLPixelFormatRGBA8Unorm_sRGB,MTLPixelFormatBC1_RGBA_sRGB,MTLPixelFormatBC3_RGBA_sRGB,MTLPixelFormatRGBA8Unorm};
    MTLTextureDescriptor*d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:formats[format] width:w height:h mipmapped:NO];
    d.mipmapLevelCount=levels;d.usage=MTLTextureUsageShaderRead;d.storageMode=MTLStorageModeShared;
    id<MTLTexture>t=[s->device newTextureWithDescriptor:d];if(!t)return RHI_ERROR_OUT_OF_MEMORY;
    for(uint32_t i=0;i<levels;++i){
        rhi_texture_level_t l=layout[i];
        size_t pitch=bc?((l.width+3u)/4u)*(format==RHI_TEXTURE_BC1_SRGB?8u:16u):(size_t)l.width*4u;
        [t replaceRegion:MTLRegionMake2D(0,0,l.width,l.height) mipmapLevel:i withBytes:(const unsigned char*)data+l.offset bytesPerRow:pitch];
    }
    MetalResource*r=reserve(s,METAL_TEXTURE,t,out);[t release];return r?RHI_OK:RHI_ERROR_LIMIT;
}}
static rhi_result_t create_texture(void *state,const rhi_texture_desc_t *d,rhi_texture_t *out) {
    size_t bytes=0;rhi_result_t res=rhi_texture_chain_layout(d->width,d->height,RHI_TEXTURE_RGBA8_SRGB,1,NULL,&bytes);
    return res?res:texture_chain(state,d->width,d->height,RHI_TEXTURE_RGBA8_SRGB,1,d->rgba8,bytes,out);
}
static rhi_result_t create_sampler(void *state,const rhi_sampler_desc_t *d,rhi_sampler_t *out) {
    MetalState *s=state;MTLSamplerDescriptor *desc=[MTLSamplerDescriptor new];
    desc.supportArgumentBuffers=s->tier2;
    desc.minFilter=desc.magFilter=d->filter==RHI_FILTER_LINEAR?MTLSamplerMinMagFilterLinear:MTLSamplerMinMagFilterNearest;
    desc.mipFilter=d->filter==RHI_FILTER_LINEAR?MTLSamplerMipFilterLinear:MTLSamplerMipFilterNearest;
    desc.sAddressMode=desc.tAddressMode=d->address==RHI_ADDRESS_REPEAT?MTLSamplerAddressModeRepeat:MTLSamplerAddressModeClampToEdge;
    id<MTLSamplerState> sampler=[s->device newSamplerStateWithDescriptor:desc];[desc release];
    if(!sampler)return RHI_ERROR_OUT_OF_MEMORY;
    MetalResource *r=reserve(s,METAL_SAMPLER,sampler,out);[sampler release];return r?RHI_OK:RHI_ERROR_LIMIT;
}
static const rhi_metal_shader_t *artifact(const rhi_shader_desc_t *d) {
    if(!d->backend_data||d->backend_data_size!=sizeof(rhi_metal_shader_t))return NULL;
    const rhi_metal_shader_t *a=d->backend_data;
    if(!a->library||a->library_size<4||a->library_size>16*1024*1024||memcmp(a->library,"MTLB",4)||!a->entry||a->sizes_count>RHI_MAX_AUTO_BIND)return NULL;
    return a;
}
static id<MTLFunction> load_function(MetalState *s,const rhi_metal_shader_t *a,BOOL native) {
    const void*bytes=native?a->bindless_library:a->library;
    size_t len=native?a->bindless_library_size:a->library_size;
    const char*entry=native?a->bindless_entry:a->entry;
    if(!bytes||len<4||len>16*1024*1024||memcmp(bytes,"MTLB",4)||!entry)return nil;
    dispatch_data_t data=dispatch_data_create(bytes,len,dispatch_get_global_queue(QOS_CLASS_DEFAULT,0),DISPATCH_DATA_DESTRUCTOR_DEFAULT);
    if(!data)return nil;
    NSError *err=nil;id<MTLLibrary> lib=[s->device newLibraryWithData:data error:&err];
    dispatch_release(data);
    if(!lib)return nil;
    id<MTLFunction> fn=[lib newFunctionWithName:[NSString stringWithUTF8String:entry]];[lib release];return fn;
}
static rhi_result_t create_raster_format(void *state,const rhi_pipeline_desc_t *d,const rhi_raster_state_t *raster,MTLPixelFormat format,rhi_pipeline_t *out) {
    MetalState *s=state;
    const rhi_metal_shader_t *v=artifact(&d->vertex),*f=artifact(&d->fragment);
    if(!v||!f||v->draw_size!=d->push_size||f->draw_size!=d->push_size||v->sizes_count!=f->sizes_count||
        memcmp(v->min_bytes,f->min_bytes,sizeof(v->min_bytes))||memcmp(v->sizes_slots,f->sizes_slots,v->sizes_count))return RHI_ERROR_INVALID_ARGUMENT;
    uint32_t seen=0,buffer_mask=0,size_mask=0;
    for(uint32_t i=0;i<d->auto_bind_count;++i) {
        rhi_auto_bind_t a=d->auto_bind[i];
        if(a.slot>=RHI_MAX_AUTO_BIND||a.push_offset!=(uint32_t)a.slot*4||(seen&(1u<<a.slot)))return RHI_ERROR_INVALID_ARGUMENT;
        seen|=1u<<a.slot;
        if(a.resource_type==RHI_RESOURCE_BUFFER){if(!v->min_bytes[a.slot])return RHI_ERROR_INVALID_ARGUMENT;buffer_mask|=1u<<a.slot;}
        else if(v->min_bytes[a.slot])return RHI_ERROR_INVALID_ARGUMENT;
    }
    for(uint32_t i=0;i<v->sizes_count;++i){
        uint32_t slot=v->sizes_slots[i];if(slot>=RHI_MAX_AUTO_BIND||!(buffer_mask&(1u<<slot))||(size_mask&(1u<<slot)))return RHI_ERROR_INVALID_ARGUMENT;
        size_mask|=1u<<slot;
    }
    BOOL native=s->tier2&&v->bindless_library&&f->bindless_library;
    if((v->bindless_library!=NULL)!=(f->bindless_library!=NULL))return RHI_ERROR_INVALID_ARGUMENT;
    id<MTLFunction> vf=load_function(s,v,native),ff=load_function(s,f,native);
    if(!vf||!ff||vf.functionType!=MTLFunctionTypeVertex||ff.functionType!=MTLFunctionTypeFragment){[vf release];[ff release];return RHI_ERROR_INVALID_ARGUMENT;}
    MTLRenderPipelineDescriptor *p=[MTLRenderPipelineDescriptor new];
    p.vertexFunction=vf;p.fragmentFunction=ff;p.colorAttachments[0].pixelFormat=format;
    p.depthAttachmentPixelFormat=MTLPixelFormatDepth32Float;
    MTLRenderPipelineColorAttachmentDescriptor *color=p.colorAttachments[0];
    if(raster->blend_mode!=RHI_BLEND_OPAQUE){
        color.blendingEnabled=YES;
        // Additive uses the documented straight-source contract: src RGB
        // weighted by src alpha, plus dst RGB. Alpha channels add.
        BOOL additive=raster->blend_mode==RHI_BLEND_ADDITIVE;
        color.sourceRGBBlendFactor=raster->blend_mode==RHI_BLEND_PREMULTIPLIED?MTLBlendFactorOne:MTLBlendFactorSourceAlpha;
        color.destinationRGBBlendFactor=additive?MTLBlendFactorOne:MTLBlendFactorOneMinusSourceAlpha;
        color.sourceAlphaBlendFactor=MTLBlendFactorOne;
        color.destinationAlphaBlendFactor=additive?MTLBlendFactorOne:MTLBlendFactorOneMinusSourceAlpha;
        color.rgbBlendOperation=color.alphaBlendOperation=MTLBlendOperationAdd;
    }
    NSError *err=nil;id<MTLRenderPipelineState> ps=[s->device newRenderPipelineStateWithDescriptor:p error:&err];
    id<MTLRenderPipelineState> window_ps=nil;
    // The sRGB swap attachment accepts linear shader output and blends in
    // linear space. Match its native BGRA ordering, not an unrelated UNORM
    // or HDR offscreen pipeline.
    BOOL window_variant=s->layer&&format==MTLPixelFormatRGBA8Unorm_sRGB;
    if(ps&&window_variant){
        p.colorAttachments[0].pixelFormat=s->layer.pixelFormat;
        window_ps=[s->device newRenderPipelineStateWithDescriptor:p error:&err];
    }
    [p release];[vf release];[ff release];
    if(!ps||(window_variant&&!window_ps)){[ps release];[window_ps release];return RHI_ERROR_BACKEND;}
    static const MTLCompareFunction compare[]={MTLCompareFunctionAlways,MTLCompareFunctionLess,MTLCompareFunctionLessEqual,
        MTLCompareFunctionEqual,MTLCompareFunctionGreater,MTLCompareFunctionGreaterEqual,MTLCompareFunctionNotEqual,MTLCompareFunctionAlways};
    MTLDepthStencilDescriptor *ds=[MTLDepthStencilDescriptor new];
    ds.depthCompareFunction=compare[raster->depth_compare];ds.depthWriteEnabled=raster->depth_write!=0;
    id<MTLDepthStencilState> depth=[s->device newDepthStencilStateWithDescriptor:ds];[ds release];
    if(!depth){[ps release];[window_ps release];return RHI_ERROR_BACKEND;}
    MetalResource *r=reserve(s,METAL_PIPELINE,ps,out);[ps release];if(!r){[window_ps release];[depth release];return RHI_ERROR_LIMIT;}
    r->window_pipeline=window_ps;r->bindless=native;r->depth_state=depth;r->color_format=format;
    r->cull=raster->cull_mode;r->winding=raster->front_face;
    r->push_size=d->push_size;r->count=d->auto_bind_count;r->sizes_count=v->sizes_count;
    if(r->count)memcpy(r->bindings,d->auto_bind,r->count*sizeof(rhi_auto_bind_t));
    memcpy(r->minima,v->min_bytes,sizeof(r->minima));memcpy(r->sizes_slots,v->sizes_slots,v->sizes_count);
    return RHI_OK;
}
static rhi_result_t create_raster(void *state,const rhi_pipeline_desc_t *d,const rhi_raster_state_t *raster,rhi_pipeline_t *out){
    MetalState *s=state;
    return create_raster_format(state,d,raster,s->layer?MTLPixelFormatRGBA8Unorm_sRGB:MTLPixelFormatRGBA8Unorm,out);
}
static rhi_result_t create_pipeline(void *state,const rhi_pipeline_desc_t *d,rhi_pipeline_t *out){
    rhi_raster_state_t raster={d->depth_test?RHI_DEPTH_LESS:RHI_DEPTH_OFF,d->depth_test!=0,
        d->alpha_blend?RHI_BLEND_STRAIGHT:RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    return create_raster(state,d,&raster,out);
}
static rhi_result_t create_target_raster(void *state,const rhi_pipeline_desc_t *d,const rhi_raster_state_t *raster,uint32_t format,rhi_pipeline_t *out){
    const BOOL depth_only=format==RHI_TARGET_FORMAT_DEPTH_ONLY_D32;
    MTLPixelFormat native=target_format(format);
    if(!depth_only&&native==MTLPixelFormatInvalid)return RHI_ERROR_UNSUPPORTED;
    if(depth_only&&(raster->depth_compare==RHI_DEPTH_OFF||raster->blend_mode!=RHI_BLEND_OPAQUE))return RHI_ERROR_INVALID_ARGUMENT;
    return create_raster_format(state,d,raster,native,out);
}
static rhi_result_t destroy_buffer(void*s,rhi_buffer_t h){return remove_kind(s,h,METAL_BUFFER);}
static rhi_result_t destroy_texture(void*s,rhi_texture_t h){return remove_kind(s,h,METAL_TEXTURE);}
static rhi_result_t destroy_sampler(void*s,rhi_sampler_t h){return remove_kind(s,h,METAL_SAMPLER);}
static rhi_result_t destroy_pipeline(void*s,rhi_pipeline_t h){return remove_kind(s,h,METAL_PIPELINE);}
static uint32_t pipeline_live(void*s,uint32_t h){return lookup(s,h,METAL_PIPELINE)!=NULL;}
/* Exact per-frame heap, allocated from GPU-retired mapped storage. Every
 * entry is immutable while submitted. New uploads update only fresh slots
 * before submission. The command records each referenced resource for
 * residency, and a completion block retains indirect objects through GPU use. */
static void heap_store(MetalState*s,const MetalResource*r) {
    if(!s->heap.cpu)return;
    if(@available(macOS 13.0,*)){
        uint32_t i=r->handle&RHI_HANDLE_SLOT_MASK;
        uint64_t*buffers=s->heap.cpu,*textures=buffers+METAL_BUFFER_HEAP,*samplers=textures+METAL_TEXTURE_HEAP;
        uint32_t*sizes=(uint32_t*)(samplers+METAL_SAMPLER_HEAP);
        if(r->kind==METAL_BUFFER&&i<METAL_BUFFER_HEAP){
            id<MTLBuffer>b=r->object;buffers[i]=b.gpuAddress+r->offset;sizes[i]=(uint32_t)r->bytes;
        }else if(r->kind==METAL_TEXTURE&&i<METAL_TEXTURE_HEAP){
            id<MTLTexture>t=r->object;MTLResourceID rid=t.gpuResourceID;memcpy(&textures[i],&rid,8);
        }else if(r->kind==METAL_SAMPLER&&i<METAL_SAMPLER_HEAP){
            id<MTLSamplerState>sampler=r->object;MTLResourceID rid=sampler.gpuResourceID;memcpy(&samplers[i],&rid,8);
        }
    }
}
static rhi_result_t ensure_heap(MetalState*s){
    if(!s->heap.cpu){
        rhi_result_t result=hue_metal_frame_alloc_growing(s->ring,METAL_HEAP_BYTES,256,METAL_UPLOAD_MAX_BYTES,&s->heap);
        if(result)return result;
        memset(s->heap.cpu,0,METAL_HEAP_BYTES);
        // Scan only live shader rows, never opaque object indices or vacant
        // large structs. The immutable frame tables have independent kinds.
        for(uint32_t word=0;word<METAL_SHADER_ROWS/32u;++word){
            for(uint32_t bits=s->live_rows[word];bits;bits&=bits-1u){
                uint32_t row=word*32u+(uint32_t)__builtin_ctz(bits);
                heap_store(s,&s->rows[row]);
            }
        }
        s->indirect_resident=[[NSMutableArray alloc] init];
        memset(s->retained,0,sizeof(s->retained));
    }
    if(!s->heap_bound){
        size_t base=s->heap.offset;
        const size_t offsets[]={base,base+METAL_BUFFER_HEAP*8,base+(METAL_BUFFER_HEAP+METAL_TEXTURE_HEAP)*8,
            base+(METAL_BUFFER_HEAP+METAL_TEXTURE_HEAP+METAL_SAMPLER_HEAP)*8};
        const uint32_t slots[]={0,1,2,30};
        for(uint32_t i=0;i<4;++i){
            [s->encoder setVertexBuffer:s->heap.buffer offset:offsets[i] atIndex:slots[i]];
            [s->encoder setFragmentBuffer:s->heap.buffer offset:offsets[i] atIndex:slots[i]];
        }
        s->heap_bound=1;
    }
    return RHI_OK;
}
static rhi_result_t begin_frame(void *state){@autoreleasepool {
    MetalState*s=state;
    if(s->layer){
        if(![NSThread isMainThread])return RHI_ERROR_INVALID_STATE;
        if(!s->window.isVisible||s->window.isMiniaturized||s->view.window!=s->window||
           s->view.layer!=s->host_layer||s->layer.superlayer!=s->host_layer)return RHI_SKIP;
        NSRect backing=[s->view convertRectToBacking:s->view.bounds];
        if(backing.size.width<1||backing.size.height<1)return RHI_SKIP;
        if(backing.size.width>16384||backing.size.height>16384)return RHI_ERROR_LIMIT;
        CGFloat scale=s->window.backingScaleFactor;
        CGSize size=CGSizeMake(llround(backing.size.width),llround(backing.size.height));
        if(!CGRectEqualToRect(s->layer.frame,s->view.bounds)||
           !CGSizeEqualToSize(s->layer.drawableSize,size)||s->layer.contentsScale!=scale){
            [CATransaction begin];[CATransaction setDisableActions:YES];
            s->layer.frame=s->view.bounds;s->layer.contentsScale=scale;s->layer.drawableSize=size;
            [CATransaction commit];
            // Submit the attachment/size transaction before acquiring its
            // first drawable; normal steady frames never flush CoreAnimation.
            [CATransaction flush];
        }
    }
    rhi_result_t res=hue_metal_frame_begin(s->ring,&s->command);
    if(res)return res;
    if(s->layer){
        s->drawable=[[s->layer nextDrawable] retain];
        if(!s->drawable){hue_metal_frame_cancel(s->ring);s->command=nil;return RHI_SKIP;}
    }
    s->presented=0;s->heap_bound=0;return RHI_OK;
}}
static rhi_result_t upload(void *state,const void *data,size_t size,rhi_buffer_t *out) {
    MetalState*s=state;HueMetalFrameSpan span;MetalSlot slot;
    // Reserve an actual unexhausted slot before consuming ring bytes.
    // A failed ring allocation restores the generation and cursor exactly.
    if(!reserve_slot(s,METAL_BUFFER,YES,&slot))return RHI_ERROR_LIMIT;
    rhi_result_t res=hue_metal_frame_alloc_growing(s->ring,size,256,METAL_UPLOAD_MAX_BYTES,&span);
    if(res){cancel_slot(&slot);return res;}
    memcpy(span.cpu,data,size);
    MetalResource *r=publish_slot(s,&slot,span.buffer,out);
    r->transient=1;r->offset=span.offset;r->bytes=size;heap_store(s,r);return RHI_OK;
}
/* Commands share one queue. A completed latest use proves every older GPU
 * use finished as well. Track shader reads and index reads, not merely draws
 * which happen to change resources. No per-draw retain on repeated use. */
static void mark_buffer_used(MetalState*s,MetalResource*r){
    if(r->transient||r->last_use==s->command)return;
    [r->last_use release];r->last_use=[s->command retain];
}
static rhi_result_t update_buffer(void*state,rhi_buffer_t handle,size_t offset,const void*data,size_t size){
    MetalState*s=state;MetalResource*r=lookup(s,handle,METAL_BUFFER);
    if(!r)return RHI_ERROR_INVALID_HANDLE;
    if(r->transient)return RHI_ERROR_INVALID_STATE;
    if(offset>r->bytes||size>r->bytes-offset)return RHI_ERROR_INVALID_ARGUMENT;
    id<MTLBuffer> dest=r->object;
    // Shared unified-memory storage: if no encoded/in-flight consumer exists,
    // memcpy is the entire upload. No staging resource, GPU copy or CPU wait.
    if(!r->last_use||r->last_use.status==MTLCommandBufferStatusCompleted){
        [r->last_use release];r->last_use=nil;
        memcpy((unsigned char*)dest.contents+offset,data,size);
        s->direct_update_bytes+=size;return RHI_OK;
    }
    if(r->last_use.status==MTLCommandBufferStatusError)return RHI_ERROR_BACKEND;
    // Earlier encoder(s) may still observe the old value. The write must be
    // ordered on the GPU, even on unified memory. Reuse a retired mapped page.
    HueMetalFrameSpan span;id<MTLBuffer> dedicated=nil;
    // Reuse the same bounded GPU-retired spill pool as transient uploads.
    // A shared destination still needs an ordered GPU copy while an earlier
    // consumer is live; only the source allocation is reused.
    rhi_result_t result=hue_metal_frame_alloc_growing(s->ring,size,4,METAL_UPLOAD_MAX_BYTES,&span);
    if(result==RHI_ERROR_LIMIT||result==RHI_ERROR_OUT_OF_MEMORY){
        // Preserve the exact-size dedicated fallback for over-budget updates
        // or when allocating a larger reusable page fails.
        dedicated=[s->device newBufferWithBytes:data length:size options:MTLResourceStorageModeShared|MTLResourceCPUCacheModeWriteCombined];
        if(!dedicated)return RHI_ERROR_OUT_OF_MEMORY;
        span.buffer=dedicated;span.offset=0;
    }else if(result)return result;
    else memcpy(span.cpu,data,size);
    id<MTLBlitCommandEncoder> blit=[s->command blitCommandEncoder];
    if(!blit){[dedicated release];return RHI_ERROR_BACKEND;}
    [blit copyFromBuffer:span.buffer sourceOffset:span.offset toBuffer:dest destinationOffset:offset size:size];
    [blit endEncoding];[dedicated release];mark_buffer_used(s,r);
    s->ordered_update_bytes+=size;return RHI_OK;
}
static id<MTLTexture> depth_new(MetalState*s,NSUInteger w,NSUInteger h,BOOL sampled){
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:w height:h mipmapped:NO];
    d.usage=MTLTextureUsageRenderTarget|(sampled?MTLTextureUsageShaderRead:0);
    d.storageMode=MTLStorageModePrivate;
    return [s->device newTextureWithDescriptor:d];
}
static void depth_attachment(MTLRenderPassDescriptor*p,id<MTLTexture> depth,BOOL sampled){
    p.depthAttachment.texture=depth;
    p.depthAttachment.loadAction=MTLLoadActionClear;p.depthAttachment.clearDepth=1.0;
    p.depthAttachment.storeAction=sampled?MTLStoreActionStore:MTLStoreActionDontCare;
}
static rhi_result_t begin_pass(void*state,const rhi_pass_desc_t*d){@autoreleasepool {
    MetalState*s=state;if(!s->layer)return RHI_ERROR_UNSUPPORTED;
    if(![NSThread isMainThread]||!s->drawable)return RHI_ERROR_INVALID_STATE;
    for(uint32_t i=0;i<4;++i)if(!(d->clear_color[i]>=0&&d->clear_color[i]<=1))return RHI_ERROR_INVALID_ARGUMENT;
    MTLRenderPassDescriptor*p=[MTLRenderPassDescriptor renderPassDescriptor];
    id<MTLTexture> drawable=s->drawable.texture;
    if(!s->window_depth||s->window_depth.width!=drawable.width||s->window_depth.height!=drawable.height){
        id<MTLTexture> depth=depth_new(s,drawable.width,drawable.height,NO);
        if(!depth)return RHI_ERROR_OUT_OF_MEMORY;
        [s->window_depth release];s->window_depth=depth;
    }
    depth_attachment(p,s->window_depth,NO);
    p.colorAttachments[0].texture=drawable;
    p.colorAttachments[0].loadAction=MTLLoadActionClear;p.colorAttachments[0].storeAction=MTLStoreActionStore;
    p.colorAttachments[0].clearColor=MTLClearColorMake(d->clear_color[0],d->clear_color[1],d->clear_color[2],d->clear_color[3]);
    s->encoder=[[s->command renderCommandEncoderWithDescriptor:p] retain];
    if(!s->encoder)return RHI_ERROR_BACKEND;
    s->window_pass=1;s->pipeline=NULL;memset(s->resident_pass,0,sizeof(s->resident_pass));return RHI_OK;
}}
static rhi_result_t end_pass(void*state){
    MetalState*s=state;if(!s->window_pass)return RHI_ERROR_INVALID_STATE;
    [s->encoder endEncoding];[s->encoder release];s->encoder=nil;
    s->window_pass=0;s->presented=1;s->pipeline=NULL;return RHI_OK;
}
static rhi_result_t set_pipeline(void*state,rhi_pipeline_t h) {
    MetalState*s=state;MetalResource*r=lookup(s,h,METAL_PIPELINE);if(!r)return RHI_ERROR_INVALID_HANDLE;
    // Refuse a mismatched attachment before mutating encoder/bound state.
    // A caller can recover by binding the correct pipeline in the same pass.
    MetalResource*t=s->target?lookup(s,s->target,METAL_TARGET):NULL;
    MTLPixelFormat expected=s->target_color&&t?t->color_format:MTLPixelFormatInvalid;
    if(s->window_pass?!r->window_pipeline:(!t||expected!=r->color_format))
        return RHI_ERROR_INVALID_STATE;
    [s->encoder setRenderPipelineState:s->window_pass?r->window_pipeline:r->object];
    [s->encoder setDepthStencilState:r->depth_state];
    [s->encoder setCullMode:r->cull==RHI_CULL_BACK?MTLCullModeBack:r->cull==RHI_CULL_FRONT?MTLCullModeFront:MTLCullModeNone];
    [s->encoder setFrontFacingWinding:r->winding==RHI_FRONT_CW?MTLWindingClockwise:MTLWindingCounterClockwise];
    if(!s->pipeline||!s->pipeline->bindless||!r->bindless)s->heap_bound=0;
    s->pipeline=r;s->pushed=r->push_size==0;return RHI_OK;
}
static rhi_result_t push(void*state,const void*data,uint32_t size) {
    MetalState*s=state;MetalResource*p=s->pipeline;
    if(size!=p->push_size)return RHI_ERROR_INVALID_ARGUMENT;
    if(size)memcpy(s->payload,data,size);s->pushed=1;return RHI_OK;
}
static rhi_result_t prepare_draw(MetalState*s) {
    MetalResource*p=s->pipeline;
    if(!s->pushed)return RHI_ERROR_INVALID_STATE;
    MetalResource *resources[RHI_MAX_AUTO_BIND]={0};uint32_t sizes[RHI_MAX_AUTO_BIND]={0};
    /* Resolve every handle before encoding any draw: an error cannot leave bad
       Metal state or silently fall back to an unrelated resource. */
    for(uint32_t i=0;i<p->count;++i){
        rhi_auto_bind_t a=p->bindings[i];uint32_t h;memcpy(&h,s->payload+a.push_offset,4);
        MetalResource*r=lookup(s,h,a.resource_type+METAL_BUFFER);
        if(!r)return RHI_ERROR_INVALID_HANDLE;
        if(a.resource_type==RHI_RESOURCE_BUFFER&&(r->bytes<p->minima[a.slot]||r->bytes>UINT32_MAX))return RHI_ERROR_INVALID_ARGUMENT;
        if(a.resource_type==RHI_RESOURCE_TEXTURE&&r->target_texture){
            MetalResource*target=lookup(s,r->target_texture,METAL_TARGET);
            if(!target||r->target_texture==s->target)return RHI_ERROR_INVALID_STATE;
            id<MTLCommandBuffer> producer=h==target->depth_texture?target->depth_written:
                h==target->target_texture?target->written:nil;
            if(!producer||producer.status==MTLCommandBufferStatusError)return RHI_ERROR_INVALID_STATE;
        }
        resources[a.slot]=r;
    }
    if(p->bindless){
        rhi_result_t res=ensure_heap(s);if(res)return res;
        for(uint32_t i=0;i<p->count;++i){
            rhi_auto_bind_t a=p->bindings[i];MetalResource*r=resources[a.slot];
            // Equal low buffer/texture/sampler indices name distinct objects.
            // Track residency/retention by the validated typed row instead.
            uint32_t row=(uint32_t)(r-s->rows);
            if(!s->retained[row]){
                [s->indirect_resident addObject:r->object];s->retained[row]=1;
            }
            if(a.resource_type!=RHI_RESOURCE_SAMPLER&&!s->resident_pass[row]){
                [s->encoder useResource:r->object usage:MTLResourceUsageRead stages:MTLRenderStageVertex|MTLRenderStageFragment];
                s->resident_pass[row]=1;
            }
        }
    }else{
    for(uint32_t i=0;i<p->sizes_count;++i)sizes[i]=(uint32_t)resources[p->sizes_slots[i]]->bytes;
    for(uint32_t i=0;i<p->count;++i){
        rhi_auto_bind_t a=p->bindings[i];MetalResource*r=resources[a.slot];
        switch(a.resource_type){
        case RHI_RESOURCE_BUFFER:
            [s->encoder setVertexBuffer:r->object offset:r->offset atIndex:a.slot];
            [s->encoder setFragmentBuffer:r->object offset:r->offset atIndex:a.slot];break;
        case RHI_RESOURCE_TEXTURE:
            [s->encoder setVertexTexture:r->object atIndex:a.slot];[s->encoder setFragmentTexture:r->object atIndex:a.slot];break;
        case RHI_RESOURCE_SAMPLER:
            [s->encoder setVertexSamplerState:r->object atIndex:a.slot];[s->encoder setFragmentSamplerState:r->object atIndex:a.slot];break;
        }
    }
    if(p->sizes_count){[s->encoder setVertexBytes:sizes length:p->sizes_count*4 atIndex:30];[s->encoder setFragmentBytes:sizes length:p->sizes_count*4 atIndex:30];}
    }
    if(p->push_size){[s->encoder setVertexBytes:s->payload length:p->push_size atIndex:29];[s->encoder setFragmentBytes:s->payload length:p->push_size atIndex:29];}
    for(uint32_t i=0;i<p->count;++i)if(p->bindings[i].resource_type==RHI_RESOURCE_BUFFER)
        mark_buffer_used(s,resources[p->bindings[i].slot]);
    return RHI_OK;
}
static rhi_result_t draw(void*state,uint32_t count,uint32_t first){
    MetalState*s=state;rhi_result_t result=prepare_draw(s);if(result)return result;
    [s->encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:first vertexCount:count];return RHI_OK;
}
static rhi_result_t draw_indexed(void*state,rhi_buffer_t handle,uint32_t count,uint32_t first,int32_t base,uint32_t instances,uint32_t first_instance){
    MetalState*s=state;MetalResource*r=lookup(s,handle,METAL_BUFFER);
    if(!r)return RHI_ERROR_INVALID_HANDLE;
    if(first>r->bytes/4||count>r->bytes/4-first)return RHI_ERROR_INVALID_ARGUMENT;
    rhi_result_t result=prepare_draw(s);if(result)return result;
    mark_buffer_used(s,r);
    [s->encoder drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:count indexType:MTLIndexTypeUInt32
        indexBuffer:r->object indexBufferOffset:r->offset+(size_t)first*4 instanceCount:instances baseVertex:base baseInstance:first_instance];
    return RHI_OK;
}
static rhi_result_t end_frame(void*state) {@autoreleasepool {
    MetalState*s=state;id<MTLCommandBuffer> command=[s->command retain];
    if(s->presented){
        if(s->surface.will_present)s->surface.will_present(s->surface.user,s->drawable,s->command);
        if(s->present_counter){
            HueMetalPresentedCounter *counter=s->present_counter;
            [s->drawable addPresentedHandler:^(id<MTLDrawable> drawable){
                if(drawable.presentedTime>0)atomic_fetch_add(&counter->count,1);
            }];
        }
        [s->command presentDrawable:s->drawable];
    }
    if(s->indirect_resident){
        NSArray *retired=s->indirect_resident;
        [s->command addCompletedHandler:^(id<MTLCommandBuffer> cb){(void)cb;(void)retired.count;}];
        [s->indirect_resident release];s->indirect_resident=nil;
    }
    rhi_result_t res=hue_metal_frame_submit(s->ring);
    memset(&s->heap,0,sizeof(s->heap));s->heap_bound=0;
    [s->drawable release];s->drawable=nil;s->presented=0;
    if(res){hue_metal_frame_cancel(s->ring);[command release];}
    else{[s->last release];s->last=command;}
    if(res)for(uint32_t i=0;i<METAL_ROW_COUNT;++i){
        MetalResource*r=&s->rows[i];
        if(r->written==s->command){[r->written release];r->written=nil;}
        if(r->depth_written==s->command){[r->depth_written release];r->depth_written=nil;}
        // Cancelled recording must not permit a direct CPU write over an
        // older still-pending frame; conservatively fence on last submission.
        if(r->last_use==s->command){[r->last_use release];r->last_use=[s->last retain];}
    }
    s->command=nil;
    for(uint32_t i=METAL_PERSISTENT_BUFFERS;i<METAL_BUFFER_HEAP;++i)release_row(s,&s->rows[i]);
    return res;
}}
static rhi_result_t create_target_common(void*state,const rhi_target_desc_t*d,rhi_target_t*out,rhi_texture_t*texture,rhi_texture_t*depth_texture){
    MetalState*s=state;MTLPixelFormat format=target_format(d->color_format);if(format==MTLPixelFormatInvalid)return RHI_ERROR_UNSUPPORTED;
    MetalSlot slots[3];uint32_t reserved=0;
    const uint32_t count=1u+(d->sampled!=0)+(depth_texture!=NULL);
    // Multi-handle targets publish only after all slots and attachments exist.
    // On partial failure, neither an issued identity nor a row survives.
    while(reserved<count){
        if(!reserve_slot(s,reserved?METAL_TEXTURE:METAL_TARGET,NO,&slots[reserved])){
            while(reserved)cancel_slot(&slots[--reserved]);
            return RHI_ERROR_LIMIT;
        }
        ++reserved;
    }
    id<MTLTexture>t=nil;rhi_result_t res=texture_new(s,d->width,d->height,format,MTLTextureUsageRenderTarget|(d->sampled?MTLTextureUsageShaderRead:0),&t);
    id<MTLTexture>depth=res?nil:depth_new(s,d->width,d->height,depth_texture!=NULL);
    if(res||!depth){
        [t release];while(reserved)cancel_slot(&slots[--reserved]);
        return res?res:RHI_ERROR_OUT_OF_MEMORY;
    }
    MetalResource*r=publish_slot(s,&slots[0],t,out);
    r->color_format=format;r->depth=depth;
    uint32_t next=1;
    if(d->sampled){
        MetalResource*tr=publish_slot(s,&slots[next++],t,texture);
        tr->target_texture=*out;r->target_texture=*texture;
    }
    if(depth_texture){
        MetalResource*tr=publish_slot(s,&slots[next],depth,depth_texture);
        tr->target_texture=*out;r->depth_texture=*depth_texture;
    }
    [t release];return RHI_OK;
}
static rhi_result_t create_target(void*state,const rhi_target_desc_t*d,rhi_target_t*out,rhi_texture_t*texture){
    return create_target_common(state,d,out,texture,NULL);
}
static rhi_result_t create_with_depth(void*state,const rhi_target_desc_t*d,rhi_target_t*out,rhi_texture_t*texture,rhi_texture_t*depth){
    return create_target_common(state,d,out,texture,depth);
}
static rhi_result_t destroy_target(void*state,rhi_target_t h){
    MetalState*s=state;MetalResource*r=lookup(s,h,METAL_TARGET);if(!r)return RHI_ERROR_INVALID_HANDLE;
    if(r->target_texture)release_row(s,lookup(s,r->target_texture,METAL_TEXTURE));
    if(r->depth_texture)release_row(s,lookup(s,r->depth_texture,METAL_TEXTURE));release_row(s,r);return RHI_OK;
}
static rhi_texture_t target_texture(const void*state,rhi_target_t h){
    MetalResource*r=lookup((MetalState*)state,h,METAL_TARGET);return r?r->target_texture:0;
}
/* Explicit RGBA attachment passes require the sampled D32 allocation;
 * legacy color+depth begin keeps its prior clear/store behavior. */
static BOOL producer_ready(id<MTLCommandBuffer> p){return p&&p.status!=MTLCommandBufferStatusError;}
static rhi_result_t begin_target_common(void*state,rhi_target_t h,const float c[4],const rhi_target_pass_desc_t*pass){@autoreleasepool {
    MetalState*s=state;MetalResource*r=lookup(s,h,METAL_TARGET);if(!r)return RHI_ERROR_INVALID_HANDLE;
    if(!s->command||s->encoder||s->target||s->window_pass)return RHI_ERROR_INVALID_STATE;
    const uint32_t color_op=pass?pass->color_op:RHI_ATTACHMENT_CLEAR;
    const uint32_t depth_op=pass?pass->depth_op:RHI_ATTACHMENT_CLEAR;
    if(pass){
        if(color_op>RHI_ATTACHMENT_LOAD||depth_op>RHI_ATTACHMENT_LOAD||depth_op==RHI_ATTACHMENT_OMIT)return RHI_ERROR_INVALID_ARGUMENT;
        if(!r->depth_texture||!r->depth)return RHI_ERROR_UNSUPPORTED;
        if(color_op==RHI_ATTACHMENT_CLEAR)for(unsigned i=0;i<4;++i)if(!(c[i]>=0&&c[i]<=1))return RHI_ERROR_INVALID_ARGUMENT;
        if(depth_op==RHI_ATTACHMENT_CLEAR&&!(pass->depth_clear>=0&&pass->depth_clear<=1))return RHI_ERROR_INVALID_ARGUMENT;
        if((color_op==RHI_ATTACHMENT_LOAD&&!producer_ready(r->written))||
           (depth_op==RHI_ATTACHMENT_LOAD&&!producer_ready(r->depth_written)))return RHI_ERROR_INVALID_STATE;
    }
    MTLRenderPassDescriptor*p=[MTLRenderPassDescriptor renderPassDescriptor];
    depth_attachment(p,r->depth,r->depth_texture!=0);
    if(pass){
        p.depthAttachment.loadAction=depth_op==RHI_ATTACHMENT_LOAD?MTLLoadActionLoad:MTLLoadActionClear;
        if(depth_op==RHI_ATTACHMENT_CLEAR)p.depthAttachment.clearDepth=pass->depth_clear;
    }
    if(color_op!=RHI_ATTACHMENT_OMIT){
        p.colorAttachments[0].texture=r->object;
        p.colorAttachments[0].loadAction=color_op==RHI_ATTACHMENT_LOAD?MTLLoadActionLoad:MTLLoadActionClear;
        p.colorAttachments[0].storeAction=MTLStoreActionStore;
        if(color_op==RHI_ATTACHMENT_CLEAR)p.colorAttachments[0].clearColor=MTLClearColorMake(c[0],c[1],c[2],c[3]);
    }
    s->encoder=[[s->command renderCommandEncoderWithDescriptor:p] retain];
    if(!s->encoder)return RHI_ERROR_BACKEND;
    s->target=h;s->target_color=color_op!=RHI_ATTACHMENT_OMIT;s->pipeline=NULL;memset(s->resident_pass,0,sizeof(s->resident_pass));return RHI_OK;
}}
static rhi_result_t begin_target(void*state,rhi_target_t h,const float c[4]){return begin_target_common(state,h,c,NULL);}
static rhi_result_t begin_target_pass(void*state,rhi_target_t h,const rhi_target_pass_desc_t*pass){
    return pass?begin_target_common(state,h,pass->color_clear,pass):RHI_ERROR_INVALID_ARGUMENT;
}
static rhi_result_t end_target(void*state){
    MetalState*s=state;[s->encoder endEncoding];[s->encoder release];s->encoder=nil;
    MetalResource*r=lookup(s,s->target,METAL_TARGET);
    if(s->target_color){[r->written release];r->written=[s->command retain];}
    if(r->depth_texture){[r->depth_written release];r->depth_written=[s->command retain];}
    s->target=0;s->target_color=0;s->pipeline=NULL;return RHI_OK;
}
static uint32_t target_capabilities(const void*state){
    return state?RHI_TARGET_CAP_DEPTH_ONLY_D32|RHI_TARGET_CAP_LOAD_PRESERVE:0;
}
static uint32_t target_format_query(const void*state,rhi_target_t h){
    MetalResource*r=lookup((MetalState*)state,h,METAL_TARGET);if(!r)return UINT32_MAX;
    switch(r->color_format){
    case MTLPixelFormatRGBA8Unorm:return RHI_TARGET_FORMAT_RGBA8_UNORM;
    case MTLPixelFormatRGBA8Unorm_sRGB:return RHI_TARGET_FORMAT_RGBA8_SRGB;
    case MTLPixelFormatRGBA16Float:return RHI_TARGET_FORMAT_RGBA16_FLOAT;
    default:return UINT32_MAX;
    }
}
static rhi_result_t readback(void*state,rhi_target_t h,rhi_target_readback_desc_t*d){
    MetalState*s=state;MetalResource*r=lookup(s,h,METAL_TARGET);if(!r)return RHI_ERROR_INVALID_HANDLE;
    id<MTLTexture>t=r->object;
    size_t bpp=color_bytes(r->color_format);
    if(d->row_pitch<t.width*bpp||d->row_pitch%bpp||t.height>d->size/d->row_pitch)return RHI_ERROR_INVALID_ARGUMENT;
    if(!r->written)return RHI_ERROR_INVALID_STATE;
    [r->written waitUntilCompleted];if(r->written.status!=MTLCommandBufferStatusCompleted)return RHI_ERROR_BACKEND;
    [t getBytes:d->pixels bytesPerRow:d->row_pitch fromRegion:MTLRegionMake2D(0,0,t.width,t.height) mipmapLevel:0];return RHI_OK;
}
/* The portable map is an idle-only synchronous operation. HMC1 embeds the
 * offline MTLB and declared workgroup width. Slots 0,1,29,30 are a fixed
 * compiler/host ABI: input, output, count, logical byte lengths. No runtime
 * source compiler, resource heap, or storage binding array is involved. */
static int compute_packet(const uint32_t*words,size_t bytes,uint32_t width,rhi_metal_shader_t*out){
    if(bytes<20||bytes%4||words[0]!=UINT32_C(0x31434d48)||words[3]!=width||words[4])return 0;
    if(!width||width>METAL_COMPUTE_WIDTH)return 0;
    size_t library=words[1],entry=words[2];
    if(library<4||library>16u*1024u*1024u||entry<2||entry>256)return 0;
    size_t ew=(entry+3)/4,lw=(library+3)/4;
    if(bytes/4!=5+ew+lw)return 0;
    const unsigned char*name=(const unsigned char*)(words+5);
    const unsigned char*lib=(const unsigned char*)(words+5+ew);
    if(name[entry-1]!=0||memcmp(lib,"MTLB",4))return 0;
    for(size_t i=0;i<entry-1;++i)if(!((name[i]>='a'&&name[i]<='z')||(name[i]>='A'&&name[i]<='Z')||
        (name[i]>='0'&&name[i]<='9')||name[i]=='_'))return 0;
    for(size_t i=entry;i<ew*4;++i)if(name[i])return 0;
    for(size_t i=library;i<lw*4;++i)if(lib[i])return 0;
    memset(out,0,sizeof(*out));out->library=lib;out->library_size=library;out->entry=(const char*)name;
    return 1;
}
static rhi_result_t compute_create(void*state,const uint32_t*words,size_t bytes,uint32_t width,uint32_t capacity,uint32_t*out){@autoreleasepool{
    MetalState*s=state;rhi_metal_shader_t artifact;
    if(!compute_packet(words,bytes,width,&artifact))return RHI_ERROR_INVALID_ARGUMENT;
    if(width>s->device.maxThreadsPerThreadgroup.width||capacity>METAL_COMPUTE_ELEMENTS||
        capacity>s->device.maxBufferLength/4||1+(capacity-1)/width>METAL_COMPUTE_GROUPS)return RHI_ERROR_UNSUPPORTED;
    MetalSlot slot;if(!reserve_slot(s,METAL_COMPUTE,NO,&slot))return RHI_ERROR_LIMIT;
    id<MTLFunction> fn=load_function(s,&artifact,NO);
    if(!fn||fn.functionType!=MTLFunctionTypeKernel){[fn release];cancel_slot(&slot);return RHI_ERROR_INVALID_ARGUMENT;}
    NSError*err=nil;id<MTLComputePipelineState> pipeline=[s->device newComputePipelineStateWithFunction:fn error:&err];[fn release];
    if(!pipeline){cancel_slot(&slot);return RHI_ERROR_BACKEND;}
    if(width>pipeline.maxTotalThreadsPerThreadgroup){[pipeline release];cancel_slot(&slot);return RHI_ERROR_UNSUPPORTED;}
    size_t size=(size_t)capacity*4;
    id<MTLBuffer> input=[s->device newBufferWithLength:size options:MTLResourceStorageModeShared|MTLResourceCPUCacheModeWriteCombined];
    id<MTLBuffer> output=[s->device newBufferWithLength:size options:MTLResourceStorageModeShared];
    if(!input||!output||!input.contents||!output.contents){
        [input release];[output release];[pipeline release];cancel_slot(&slot);return RHI_ERROR_OUT_OF_MEMORY;
    }
    MetalResource*r=publish_slot(s,&slot,pipeline,out);[pipeline release];
    r->compute_input=input;r->compute_output=output;r->compute_width=width;r->compute_capacity=capacity;return RHI_OK;
}}
static rhi_result_t compute_run(void*state,uint32_t handle,const uint32_t*in,uint32_t*out,uint32_t count){@autoreleasepool{
    MetalState*s=state;MetalResource*r=lookup(s,handle,METAL_COMPUTE);
    if(!r)return RHI_ERROR_INVALID_HANDLE;
    if(count>r->compute_capacity)return RHI_ERROR_LIMIT;
    if(!count)return RHI_OK;
    uint32_t size=count*4,sizes[2]={size,size};
    memcpy(r->compute_input.contents,in,size);
    // Submit on the same queue as graphics and ordered buffer updates. Its
    // completion establishes visibility of this dispatch and all earlier
    // queued work. The private prepared pair is never borrowed by a frame.
    id<MTLCommandBuffer> command=[s->queue commandBuffer];
    if(!command)return RHI_ERROR_BACKEND;
    id<MTLComputeCommandEncoder> encoder=[command computeCommandEncoder];
    if(!encoder)return RHI_ERROR_BACKEND;
    [encoder setComputePipelineState:r->object];
    [encoder setBuffer:r->compute_input offset:0 atIndex:0];
    [encoder setBuffer:r->compute_output offset:0 atIndex:1];
    [encoder setBytes:&count length:4 atIndex:29];
    [encoder setBytes:sizes length:sizeof(sizes) atIndex:30];
    [encoder dispatchThreadgroups:MTLSizeMake(1+(count-1)/r->compute_width,1,1)
        threadsPerThreadgroup:MTLSizeMake(r->compute_width,1,1)];
    [encoder endEncoding];[command commit];[command waitUntilCompleted];
    if(command.status!=MTLCommandBufferStatusCompleted||(s->last&&s->last.status==MTLCommandBufferStatusError))return RHI_ERROR_BACKEND;
    memcpy(out,r->compute_output.contents,size);
    return RHI_OK;
}}
static rhi_result_t compute_destroy(void*state,uint32_t handle){return remove_kind(state,handle,METAL_COMPUTE);}
static void caps(const void*state,rhi_capabilities_t*out){
    const MetalState*s=state;out->compute=1;out->timestamps=1;
    out->max_workgroup_size=(uint32_t)MIN(s->device.maxThreadsPerThreadgroup.width,METAL_COMPUTE_WIDTH);
    out->max_workgroups=METAL_COMPUTE_GROUPS;out->max_texture_size=16384;out->max_buffers=METAL_PERSISTENT_BUFFERS;out->max_textures=METAL_TEXTURE_HEAP;out->max_samplers=pool_count(s,METAL_SAMPLER);out->max_pipelines=METAL_PIPELINES;out->upload_capacity=METAL_UPLOAD_CAPACITY;out->max_frame_uploads=METAL_TRANSIENT_BUFFERS;out->rgba8_srgb=1;out->bc_compression=bc_supported(s);
}
static uint32_t live_count(const MetalState*s,uint32_t begin,uint32_t count){
    uint32_t total=0;
    for(uint32_t word=begin/32u;word<(begin+count)/32u;++word)
        total+=(uint32_t)__builtin_popcount(s->live_rows[word]);
    return total;
}
static void stats(const void*state,rhi_stats_t*out){
    const MetalState*s=state;out->gpu_ns=hue_metal_frame_gpu_ns(s->ring);
    out->buffers=live_count(s,0,METAL_PERSISTENT_BUFFERS);
    out->textures=live_count(s,METAL_TEXTURE_ROW_BASE,METAL_TEXTURE_HEAP);
    out->samplers=live_count(s,METAL_SAMPLER_ROW_BASE,METAL_DIRECT_SAMPLERS);
    out->pipelines=live_count(s,METAL_PIPELINE_ROW_BASE,METAL_PIPELINES);
}
static const rhi_target_backend_t targets={RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION,create_target,destroy_target,begin_target,end_target,readback,target_texture,create_with_depth,target_capabilities,target_format_query,begin_target_pass};
static const rhi_backend_ext_t backend={
    .core={RHI_BACKEND_FILE_RELOAD_ABI_VERSION,init,metal_shutdown,bindless,create_buffer,create_texture,create_sampler,create_pipeline,destroy_buffer,destroy_texture,destroy_sampler,destroy_pipeline,upload,begin_frame,begin_pass,set_pipeline,push,draw,end_pass,end_frame},
    .targets=&targets,.pipeline_live=pipeline_live,.texture_chain=texture_chain,.capabilities=caps,.stats=stats,.compute_create=compute_create,.compute_run=compute_run,.compute_destroy=compute_destroy,.draw_indexed=draw_indexed,.update_buffer=update_buffer,.create_raster_pipeline=create_raster,.create_target_raster_pipeline=create_target_raster
};
const rhi_backend_t *rhi_metal_backend(void){return &backend.core;}

uint64_t rhi_metal_presented_frames(const rhi_t *device){
    const MetalState*s=rhi_backend_state_if(device,rhi_metal_backend());
    return s&&s->present_counter?atomic_load(&s->present_counter->count):0;
}

void rhi_metal_update_bytes(const rhi_t*device,uint64_t*direct,uint64_t*ordered){
    const MetalState*s=rhi_backend_state_if(device,rhi_metal_backend());
    if(direct)*direct=s?s->direct_update_bytes:0;
    if(ordered)*ordered=s?s->ordered_update_bytes:0;
}

int32_t rhi_metal_pipeline_binding_mode(const rhi_t*device,rhi_pipeline_t handle){
    MetalState*s=(MetalState*)rhi_backend_state_if(device,rhi_metal_backend());
    MetalResource*r=s?lookup(s,handle,METAL_PIPELINE):NULL;
    return r?(int32_t)r->bindless:-1;
}
uint64_t rhi_metal_last_gpu_ns(const rhi_t*device){
    const MetalState*s=rhi_backend_state_if(device,rhi_metal_backend());
    if(!s||!s->last||s->last.status!=MTLCommandBufferStatusCompleted)return 0;
    double start=s->last.GPUStartTime,duration=(s->last.GPUEndTime-start)*1e9;
    return start>0.0&&isfinite(duration)&&duration>=1.0&&duration<(double)UINT64_MAX?(uint64_t)duration:0;
}
