// Native mixed-resource capacity and retirement witness. Private backend
// state is used only to gate GPU completion and report structure size.
#define RHI_IMPLEMENTATION
#import "rhi_metal.m"
#include <stdio.h>
#include <stdlib.h>
#define CHECK(x) do {if(!(x)){fprintf(stderr,"mixed capacity line %d: %s\n",__LINE__,#x);return 1;}}while(0)
enum{NBUFFER=256,NTEXTURE=256,NSAMPLER=256,NUPLOAD=256};
typedef struct{uint32_t handles[4];float ink[4];uint32_t selection,padding[3];} Draw;
static int begin_draw(rhi_t*r,rhi_pipeline_t p,rhi_target_t t,const Draw*d){
    const float clear[]={0,0,0,1};
    CHECK(rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,d,sizeof(*d))==RHI_OK);return 0;
}
static int end_draw(rhi_t*r){CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);return 0;}
static int pixels(rhi_t*r,rhi_target_t t,uint8_t red,uint8_t green,uint8_t blue){
    uint8_t image[16*16*4];rhi_target_readback_desc_t rd={image,sizeof(image),16*4};
    CHECK(rhi_target_readback(r,t,&rd)==RHI_OK);
    for(unsigned i=0;i<256;++i){const uint8_t*c=image+i*4;CHECK(c[0]==red&&c[1]==green&&c[2]==blue&&c[3]==255);}
    return 0;
}
static int saturated_uploads(rhi_t*r,rhi_buffer_t*last){
    const uint32_t pad=0;float coords[]={-1,-1,0,1,3,-1,0,1,-1,3,0,1};
    for(unsigned j=0;j<NUPLOAD;++j){
        rhi_buffer_t h=0;CHECK(rhi_upload_buffer(r,j+1==NUPLOAD?(void*)coords:(const void*)&pad,j+1==NUPLOAD?sizeof(coords):sizeof(pad),&h)==RHI_OK);
        CHECK((h&RHI_HANDLE_SLOT_MASK)==NBUFFER+j);
        *last=h;
    }
    MetalState*s=(MetalState*)rhi_backend_state_if(r,rhi_metal_backend());
    size_t remaining=hue_metal_frame_available(s->ring);
    rhi_buffer_t refused=123;
    CHECK(rhi_upload_buffer(r,&pad,sizeof(pad),&refused)==RHI_ERROR_LIMIT&&!refused);
    CHECK(hue_metal_frame_available(s->ring)==remaining);
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==8);
    BOOL force=atoi(argv[7])!=0;
    unsigned samplers=force?NSAMPLER:128;
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]],*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];CHECK(direct&&native);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    MetalState*s=(MetalState*)rhi_backend_state_if(r,rhi_metal_backend());CHECK(s);
    rhi_metal_shader_t v={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=48,.min_bytes={16,16},.sizes_count=2,.sizes_slots={0,1},
        .bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]},f=v;
    f.entry=argv[3];f.bindless_entry=argv[6];
    const rhi_auto_bind_t binds[]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_TEXTURE},{12,3,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t pd={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.auto_bind=binds,.auto_bind_count=4,.push_size=48};
    rhi_pipeline_t p;CHECK(rhi_create_pipeline(r,&pd,&p)==RHI_OK);
    CHECK(rhi_metal_pipeline_binding_mode(r,p)==(int32_t)!force);
    rhi_target_desc_t target_desc={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t targets[4];rhi_texture_t unused;
    for(unsigned j=0;j<4;++j)CHECK(rhi_create_target(r,&target_desc,&targets[j],&unused)==RHI_OK);
    const float coords[]={-1,-1,0,1,3,-1,0,1,-1,3,0,1},red[]={1,0,0,1},green[]={0,1,0,1},blue[]={0,0,1,1},yellow[]={1,1,0,1};
    const uint8_t white[]={255,255,255,255},red_tex[]={255,0,0,255};
    rhi_texture_desc_t td={1,1,white};
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};
    rhi_buffer_t buffers[NBUFFER];rhi_texture_t textures[NTEXTURE];rhi_sampler_t filtering[NSAMPLER];
    unsigned nb=0,nt=0,ns=0;rhi_result_t rc=RHI_OK;
    // Interleave three ordinary resource types for a realistic mixed load.
    for(unsigned i=0;i<NBUFFER;++i){
        rhi_buffer_desc_t bd={i?sizeof(red):sizeof(coords),i?(i==1?green:red):coords};
        if((rc=rhi_create_buffer(r,&bd,&buffers[i]))!=RHI_OK)break;
        ++nb;
        if((rc=rhi_create_texture(r,&td,&textures[i]))!=RHI_OK)break;
        ++nt;
        if(i<samplers){if((rc=rhi_create_sampler(r,&sd,&filtering[i]))!=RHI_OK)break;++ns;}
    }
    if(rc){fprintf(stderr,"mixed allocation stopped: buffers=%u textures=%u samplers=%u status=%d state_bytes=%zu\n",nb,nt,ns,rc,sizeof(MetalState));rhi_shutdown(r);return 2;}
    CHECK(nb==NBUFFER&&nt==NTEXTURE&&ns==samplers);
    // Header layout unchanged: full handles remain unique even when different
    // shader resource arrays share the same numerical descriptor index.
    for(unsigned i=0;i<NBUFFER;++i){
        CHECK((buffers[i]&RHI_HANDLE_SLOT_MASK)==i&&(textures[i]&RHI_HANDLE_SLOT_MASK)==i&&buffers[i]!=textures[i]);
        if(i<samplers)CHECK((filtering[i]&RHI_HANDLE_SLOT_MASK)==i&&filtering[i]!=buffers[i]&&filtering[i]!=textures[i]);
    }
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK);
    CHECK(caps.max_buffers==NBUFFER&&caps.max_textures==NTEXTURE&&caps.max_samplers==samplers&&caps.max_pipelines==256&&caps.max_frame_uploads==NUPLOAD);
    rhi_stats_t stats;CHECK(rhi_stats(r,&stats)==RHI_OK);
    CHECK(stats.buffers==NBUFFER&&stats.textures==NTEXTURE&&stats.samplers==samplers&&stats.pipelines==1);
    CHECK(rhi_destroy_buffer(r,textures[0])==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_texture(r,buffers[0])==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_sampler(r,targets[0])==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_pipeline(r,filtering[0])==RHI_ERROR_INVALID_HANDLE);
    rhi_buffer_desc_t bd={sizeof(red),red};rhi_buffer_t refused=123;CHECK(rhi_create_buffer(r,&bd,&refused)==RHI_ERROR_LIMIT&&!refused);
    CHECK(rhi_create_texture(r,&td,&refused)==RHI_ERROR_LIMIT&&!refused);
    CHECK(rhi_create_sampler(r,&sd,&refused)==RHI_ERROR_LIMIT&&!refused);
    rhi_target_desc_t sampled={16,16,1,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t no_target=123;rhi_texture_t no_color=123,no_depth=123;
    CHECK(rhi_create_target_with_depth(r,&sampled,&no_target,&no_color,&no_depth)==RHI_ERROR_LIMIT);
    CHECK(!no_target&&!no_color&&!no_depth);
    // Opaque targets have independent capacity even when shader pools are full.
    CHECK(rhi_create_target(r,&target_desc,&no_target,&unused)==RHI_OK);
    CHECK(rhi_destroy_target(r,no_target)==RHI_OK);

    // A second actual device uses identical numeric shader/opaque indices
    // but never identical full handles, including targets and pipelines.
    rhi_t*foreign=NULL;CHECK(rhi_init(&desc,&foreign)==RHI_OK);
    rhi_buffer_t foreign_buffer;rhi_texture_t foreign_texture,foreign_color,foreign_depth;
    rhi_sampler_t foreign_sampler;rhi_pipeline_t foreign_pipe;rhi_target_t foreign_target;
    bd.data=coords;bd.size=sizeof(coords);
    CHECK(rhi_create_buffer(foreign,&bd,&foreign_buffer)==RHI_OK);
    CHECK(rhi_create_texture(foreign,&td,&foreign_texture)==RHI_OK);
    CHECK(rhi_create_sampler(foreign,&sd,&foreign_sampler)==RHI_OK);
    CHECK(rhi_create_pipeline(foreign,&pd,&foreign_pipe)==RHI_OK);
    CHECK(rhi_create_target_with_depth(foreign,&sampled,&foreign_target,&foreign_color,&foreign_depth)==RHI_OK);
    CHECK((foreign_buffer&RHI_HANDLE_SLOT_MASK)==(buffers[0]&RHI_HANDLE_SLOT_MASK)&&foreign_buffer!=buffers[0]);
    CHECK((foreign_texture&RHI_HANDLE_SLOT_MASK)==(textures[0]&RHI_HANDLE_SLOT_MASK)&&foreign_texture!=textures[0]);
    CHECK((foreign_sampler&RHI_HANDLE_SLOT_MASK)==(filtering[0]&RHI_HANDLE_SLOT_MASK)&&foreign_sampler!=filtering[0]);
    CHECK((foreign_pipe&RHI_HANDLE_SLOT_MASK)==(p&RHI_HANDLE_SLOT_MASK)&&foreign_pipe!=p);
    CHECK((foreign_target&RHI_HANDLE_SLOT_MASK)==(targets[0]&RHI_HANDLE_SLOT_MASK)&&foreign_target!=targets[0]);
    CHECK(rhi_destroy_buffer(r,foreign_buffer)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_texture(r,foreign_texture)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_sampler(r,foreign_sampler)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_pipeline(r,foreign_pipe)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_target(r,foreign_target)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_target_texture(r,foreign_target)==0&&rhi_target_texture(foreign,foreign_target)==foreign_color);
    id<MTLSharedEvent>gate=[s->device newSharedEvent];CHECK(gate);
    CHECK(rhi_begin_frame(r)==RHI_OK);[s->command encodeWaitForEvent:gate value:1];
    CHECK(rhi_update_buffer(r,foreign_buffer,0,red,sizeof(red))==RHI_ERROR_INVALID_HANDLE);
    const float clear[]={0,0,0,1};
    CHECK(rhi_begin_target(r,foreign_target,clear)==RHI_ERROR_INVALID_HANDLE);
    rhi_buffer_t last=0;CHECK(saturated_uploads(r,&last)==0);
    Draw high={{last,buffers[NBUFFER-1],textures[NTEXTURE-1],filtering[samplers-1]},{1,1,1,1},0,{0,0,0}};
    Draw low={{buffers[0],buffers[1],textures[0],filtering[0]},{1,1,1,1},0,{0,0,0}};
    CHECK(begin_draw(r,p,targets[0],&high)==0);
    // The first index outside each shader table is never a valid resource,
    // even if forged with a real generation from the maximum live slot.
    const uint32_t out_of_range[]={512,256,samplers};
    for(unsigned i=0;i<3;++i){
        const unsigned field=i?i+1:0;
        Draw outside=high;
        outside.handles[field]=(outside.handles[field]&~RHI_HANDLE_SLOT_MASK)|out_of_range[i];
        CHECK(rhi_push_constants(r,&outside,sizeof(outside))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    }
    CHECK(rhi_push_constants(r,&high,sizeof(high))==RHI_OK&&end_draw(r)==0);
    Draw wrong=low;wrong.handles[0]=textures[0];
    CHECK(begin_draw(r,p,targets[1],&wrong)==0&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_set_pipeline(r,foreign_pipe)==RHI_ERROR_INVALID_HANDLE);
    const uint32_t foreign_handles[]={foreign_buffer,foreign_buffer,foreign_texture,foreign_sampler};
    for(unsigned i=0;i<4;++i){
        wrong=low;wrong.handles[i]=foreign_handles[i];
        CHECK(rhi_push_constants(r,&wrong,sizeof(wrong))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    }
    CHECK(rhi_push_constants(r,&low,sizeof(low))==RHI_OK&&end_draw(r)==0);
    CHECK(rhi_end_frame(r)==RHI_OK);
    // Retire resources used by both arrays that share slot zero and by the
    // highest descriptors while the previous command is still GPU-gated.
    Draw old=high;
    CHECK(rhi_destroy_buffer(r,buffers[NBUFFER-1])==RHI_OK);
    CHECK(rhi_destroy_texture(r,textures[NTEXTURE-1])==RHI_OK);
    CHECK(rhi_destroy_sampler(r,filtering[samplers-1])==RHI_OK);
    CHECK(rhi_destroy_texture(r,textures[0])==RHI_OK);
    CHECK(rhi_destroy_sampler(r,filtering[0])==RHI_OK);
    bd.data=blue;
    CHECK(rhi_create_buffer(r,&bd,&buffers[NBUFFER-1])==RHI_OK);
    td.rgba8=red_tex;CHECK(rhi_create_texture(r,&td,&textures[0])==RHI_OK);
    td.rgba8=white;CHECK(rhi_create_texture(r,&td,&textures[NTEXTURE-1])==RHI_OK);
    CHECK(rhi_create_sampler(r,&sd,&filtering[0])==RHI_OK);
    CHECK(rhi_create_sampler(r,&sd,&filtering[samplers-1])==RHI_OK);
    CHECK((buffers[NBUFFER-1]&RHI_HANDLE_SLOT_MASK)==NBUFFER-1);
    CHECK((textures[0]&RHI_HANDLE_SLOT_MASK)==0&&(textures[NTEXTURE-1]&RHI_HANDLE_SLOT_MASK)==NTEXTURE-1);
    CHECK((filtering[samplers-1]&RHI_HANDLE_SLOT_MASK)==samplers-1);

    CHECK(rhi_begin_frame(r)==RHI_OK);[s->command encodeWaitForEvent:gate value:1];
    CHECK(saturated_uploads(r,&last)==0);
    high.handles[0]=last;high.handles[1]=buffers[NBUFFER-1];high.handles[2]=textures[NTEXTURE-1];high.handles[3]=filtering[samplers-1];
    CHECK(begin_draw(r,p,targets[2],&high)==0);
    for(unsigned i=0;i<4;++i){
        Draw stale=high;stale.handles[i]=old.handles[i];
        CHECK(rhi_push_constants(r,&stale,sizeof(stale))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    }
    CHECK(rhi_push_constants(r,&high,sizeof(high))==RHI_OK&&end_draw(r)==0);
    CHECK(rhi_update_buffer(r,buffers[NBUFFER-1],0,yellow,sizeof(yellow))==RHI_OK);
    CHECK(begin_draw(r,p,targets[3],&high)==0&&end_draw(r)==0&&rhi_end_frame(r)==RHI_OK);
    gate.signaledValue=1;[gate release];
    CHECK(pixels(r,targets[0],255,0,0)==0&&pixels(r,targets[1],0,255,0)==0);
    CHECK(pixels(r,targets[2],0,0,255)==0&&pixels(r,targets[3],255,255,0)==0);
    CHECK(rhi_stats(r,&stats)==RHI_OK&&stats.buffers==NBUFFER&&stats.textures==NTEXTURE&&stats.samplers==samplers&&stats.pipelines==1);
    // A target's sampled color/depth consumes two texture descriptors, not
    // either buffer/sampler capacity. Partial target allocation rolled back.
    CHECK(rhi_destroy_texture(r,textures[NTEXTURE-2])==RHI_OK);
    CHECK(rhi_destroy_texture(r,textures[NTEXTURE-1])==RHI_OK);
    CHECK(rhi_create_target_with_depth(r,&sampled,&no_target,&no_color,&no_depth)==RHI_OK);
    CHECK((no_color&RHI_HANDLE_SLOT_MASK)==NTEXTURE-2&&(no_depth&RHI_HANDLE_SLOT_MASK)==NTEXTURE-1);
    CHECK(rhi_destroy_texture(r,no_color)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_texture(r,no_depth)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_target(r,no_target)==RHI_OK);
    CHECK(rhi_target_texture(r,no_target)==0);
    CHECK(rhi_destroy_texture(r,no_color)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_texture(r,no_depth)==RHI_ERROR_INVALID_HANDLE);
    // Reuse the same two actual texture indices; destroyed target-owned
    // handles remain stale while the new ordinary textures are live.
    rhi_texture_t recycled_color,recycled_depth;
    CHECK(rhi_create_texture(r,&td,&recycled_color)==RHI_OK&&rhi_create_texture(r,&td,&recycled_depth)==RHI_OK);
    CHECK((recycled_color&RHI_HANDLE_SLOT_MASK)==(no_color&RHI_HANDLE_SLOT_MASK)&&recycled_color!=no_color);
    CHECK((recycled_depth&RHI_HANDLE_SLOT_MASK)==(no_depth&RHI_HANDLE_SLOT_MASK)&&recycled_depth!=no_depth);
    CHECK(rhi_destroy_texture(r,no_color)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_texture(r,no_depth)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_begin_target(r,no_target,clear)==RHI_ERROR_INVALID_HANDLE);
    Draw recycled={{buffers[0],buffers[1],recycled_color,filtering[0]},{1,1,1,1},0,{0,0,0}};
    CHECK(begin_draw(r,p,targets[0],&recycled)==0);
    for(unsigned i=0;i<2;++i){
        Draw stale=recycled;stale.handles[2]=i?no_depth:no_color;
        CHECK(rhi_push_constants(r,&stale,sizeof(stale))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    }
    CHECK(rhi_push_constants(r,&recycled,sizeof(recycled))==RHI_OK&&end_draw(r)==0&&rhi_end_frame(r)==RHI_OK);
    CHECK(pixels(r,targets[0],0,255,0)==0);
    CHECK(rhi_destroy_texture(r,recycled_color)==RHI_OK&&rhi_destroy_texture(r,recycled_depth)==RHI_OK);
    CHECK(rhi_destroy_target(foreign,foreign_target)==RHI_OK);
    CHECK(rhi_destroy_texture(foreign,foreign_color)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_texture(foreign,foreign_depth)==RHI_ERROR_INVALID_HANDLE);
    rhi_shutdown(foreign);
    // The complete public live counts track releases, including target-owned
    // textures. Ended-frame transient handles are not persistent buffers.
    for(unsigned i=0;i<NBUFFER;++i)CHECK(rhi_destroy_buffer(r,buffers[i])==RHI_OK);
    for(unsigned i=0;i<NTEXTURE-2;++i)CHECK(rhi_destroy_texture(r,textures[i])==RHI_OK);
    for(unsigned i=0;i<samplers;++i)CHECK(rhi_destroy_sampler(r,filtering[i])==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,p)==RHI_OK);
    CHECK(rhi_stats(r,&stats)==RHI_OK&&!stats.buffers&&!stats.textures&&!stats.samplers&&!stats.pipelines);
    rhi_shutdown(r);
    printf("PASS mixed capacity buffers=%u textures=%u samplers=%u transient=%u, 1280 exact RGBA pixels, highest slots and same-index kind retirement, state_bytes=%zu row_bytes=%zu\n",nb,nt,ns,NUPLOAD,sizeof(MetalState),sizeof(MetalResource));
    return 0;
}}
