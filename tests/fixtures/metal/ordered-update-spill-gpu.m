// Native fixture uses private state only for the shared-event gate and
// observed allocation counters. All resource/scene work uses the RHI.
#define RHI_IMPLEMENTATION
#import "rhi_metal.m"
#import <objc/runtime.h>
#include <stdio.h>
#include <stdlib.h>
#define CHECK(x) do {if(!(x)){fprintf(stderr,"ordered spill line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct {uint32_t handles[4];float ink[4];uint32_t selection,padding[3];} Draw;
static IMP real_length,real_bytes;
static unsigned length_calls,bytes_calls,refused,refused_bytes;
static size_t refuse_length,refuse_bytes_length;
static id<MTLBuffer> tracked_length(id owner,SEL cmd,NSUInteger size,MTLResourceOptions options){
    ++length_calls;
    if(refuse_length&&size==refuse_length){++refused;refuse_length=0;return nil;}
    return ((id<MTLBuffer>(*)(id,SEL,NSUInteger,MTLResourceOptions))real_length)(owner,cmd,size,options);
}
static id<MTLBuffer> tracked_bytes(id owner,SEL cmd,const void*bytes,NSUInteger size,MTLResourceOptions options){
    ++bytes_calls;
    if(refuse_bytes_length&&size==refuse_bytes_length){++refused_bytes;refuse_bytes_length=0;return nil;}
    return ((id<MTLBuffer>(*)(id,SEL,const void*,NSUInteger,MTLResourceOptions))real_bytes)(owner,cmd,bytes,size,options);
}
static int fixture_draw(rhi_t*r,rhi_pipeline_t p,rhi_target_t t,const Draw*d){
    const float clear[]={0,0,0,1};
    CHECK(rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
    CHECK(rhi_push_constants(r,d,sizeof(*d))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK);return 0;
}
static int pixels(rhi_t*r,rhi_target_t t,uint8_t red,uint8_t green,uint8_t blue){
    uint8_t image[16*16*4];rhi_target_readback_desc_t rd={image,sizeof(image),16*4};
    CHECK(rhi_target_readback(r,t,&rd)==RHI_OK);
    for(unsigned i=0;i<256;++i){const uint8_t*c=image+i*4;CHECK(c[0]==red&&c[1]==green&&c[2]==blue&&c[3]==255);}
    return 0;
}
static int scene(rhi_t*r,rhi_pipeline_t p,rhi_buffer_t tint,const Draw*d,rhi_target_t t[3][4],BOOL candidate){
    const size_t large_size=1024*1024+16;
    float red[]={1,0,0,1},green[]={0,1,0,1},blue[]={0,0,1,1},yellow[]={1,1,0,1};
    unsigned char*large=calloc(large_size,1),*filler=calloc(METAL_UPLOAD_CAPACITY,1);
    CHECK(large&&filler);
    MetalState*s=(MetalState*)rhi_backend_state_if(r,rhi_metal_backend());CHECK(s);
    id<MTLSharedEvent>gate=[s->device newSharedEvent];CHECK(gate);
    unsigned warm_length=0,warm_bytes=0;
    for(unsigned batch=0;batch<4;++batch){
        for(unsigned frame=0;frame<3;++frame){@autoreleasepool{
            CHECK(rhi_begin_frame(r)==RHI_OK);
            [s->command encodeWaitForEvent:gate value:batch+1];
            rhi_buffer_t upload=0;CHECK(rhi_upload_buffer(r,filler,METAL_UPLOAD_CAPACITY,&upload)==RHI_OK);
            CHECK(rhi_update_buffer(r,tint,16,red,sizeof(red))==RHI_OK);
            CHECK(fixture_draw(r,p,t[frame][0],d)==0);
            memcpy(large,green,sizeof(green));
            CHECK(rhi_update_buffer(r,tint,16,large,large_size)==RHI_OK);
            memset(large,0,sizeof(green)); // foreign input no longer belongs to GPU
            CHECK(fixture_draw(r,p,t[frame][1],d)==0);
            CHECK(rhi_update_buffer(r,tint,16,blue,sizeof(blue))==RHI_OK);
            CHECK(fixture_draw(r,p,t[frame][2],d)==0);
            CHECK(rhi_update_buffer(r,tint,16,yellow,sizeof(yellow))==RHI_OK);
            CHECK(fixture_draw(r,p,t[frame][3],d)==0);
            CHECK(rhi_end_frame(r)==RHI_OK);
        }}
        // Each of the three command buffers has independent live source bytes.
        // A fourth begin must skip rather than wait or recycle any of them.
        rhi_result_t blocked=rhi_begin_frame(r);
        gate.signaledValue=batch+1;
        CHECK(blocked==RHI_SKIP);
        for(unsigned frame=0;frame<3;++frame){
            CHECK(pixels(r,t[frame][0],255,0,0)==0);
            CHECK(pixels(r,t[frame][1],0,255,0)==0);
            CHECK(pixels(r,t[frame][2],0,0,255)==0);
            CHECK(pixels(r,t[frame][3],255,255,0)==0);
        }
        if(!batch){warm_length=length_calls;warm_bytes=bytes_calls;}
        else if(candidate){CHECK(length_calls==warm_length&&bytes_calls==warm_bytes);}
    }
    [gate release];free(large);free(filler);
    uint64_t direct=0,ordered=0;rhi_metal_update_bytes(r,&direct,&ordered);
    CHECK(direct==4*16&&ordered==12*(large_size+32)+8*16);
    printf("PASS 12288 exact RGBA pixels, 12 frames (three gated slots), direct=%llu ordered=%llu, staging length=%u bytes=%u, warm length=%u bytes=%u\n",
        (unsigned long long)direct,(unsigned long long)ordered,length_calls,bytes_calls,warm_length,warm_bytes);
    if(candidate)CHECK(length_calls==6&&!bytes_calls);
    return 0;
}
static int fallbacks(rhi_t*r,rhi_pipeline_t p,rhi_buffer_t tint,const Draw*d,rhi_target_t t[3][4]){
    MetalState*s=(MetalState*)rhi_backend_state_if(r,rhi_metal_backend());CHECK(s);
    const float red[]={1,0,0,1},green[]={0,1,0,1};
    const size_t oversized=METAL_UPLOAD_MAX_BYTES+16,failed_size=2*1024*1024+16;
    unsigned char*buffer=calloc(oversized,1),*filler=calloc(METAL_UPLOAD_CAPACITY,1);CHECK(buffer&&filler);
    for(unsigned i=0;i<2;++i){
        CHECK(rhi_begin_frame(r)==RHI_OK);
        rhi_buffer_t upload=0;CHECK(rhi_upload_buffer(r,filler,METAL_UPLOAD_CAPACITY,&upload)==RHI_OK);
        CHECK(rhi_update_buffer(r,tint,16,red,sizeof(red))==RHI_OK);
        CHECK(fixture_draw(r,p,t[0][0],d)==0);
        memcpy(buffer,green,sizeof(green));
        unsigned bytes_before=bytes_calls,refused_before=refused;
        if(i==1)refuse_length=failed_size;
        CHECK(rhi_update_buffer(r,tint,16,buffer,i?failed_size:oversized)==RHI_OK);
        memset(buffer,0,sizeof(green));
        CHECK(bytes_calls==bytes_before+1);
        CHECK(refused==refused_before+(i==1));
        CHECK(fixture_draw(r,p,t[0][1],d)==0&&rhi_end_frame(r)==RHI_OK);
        CHECK(pixels(r,t[0][0],255,0,0)==0&&pixels(r,t[0][1],0,255,0)==0);
    }
    // If both growth and the exact-size fallback fail, the previously
    // encoded color remains intact, no ordered update is counted, and a
    // subsequent small update can recover in the same frame.
    const size_t fail_both=3*1024*1024+16;
    const float blue[]={0,0,1,1};
    CHECK(rhi_begin_frame(r)==RHI_OK);
    rhi_buffer_t upload=0;CHECK(rhi_upload_buffer(r,filler,METAL_UPLOAD_CAPACITY,&upload)==RHI_OK);
    CHECK(rhi_update_buffer(r,tint,16,red,sizeof(red))==RHI_OK);
    CHECK(fixture_draw(r,p,t[0][0],d)==0);
    uint64_t direct_before=0,ordered_before=0,direct_after=0,ordered_after=0;
    rhi_metal_update_bytes(r,&direct_before,&ordered_before);
    unsigned refused_before=refused,refused_bytes_before=refused_bytes;
    refuse_length=fail_both;refuse_bytes_length=fail_both;
    memcpy(buffer,green,sizeof(green));
    CHECK(rhi_update_buffer(r,tint,16,buffer,fail_both)==RHI_ERROR_OUT_OF_MEMORY);
    CHECK(refused==refused_before+1&&refused_bytes==refused_bytes_before+1);
    rhi_metal_update_bytes(r,&direct_after,&ordered_after);
    CHECK(direct_after==direct_before&&ordered_after==ordered_before);
    CHECK(fixture_draw(r,p,t[0][1],d)==0);
    CHECK(rhi_update_buffer(r,tint,16,blue,sizeof(blue))==RHI_OK);
    CHECK(fixture_draw(r,p,t[0][2],d)==0&&rhi_end_frame(r)==RHI_OK);
    CHECK(pixels(r,t[0][0],255,0,0)==0&&pixels(r,t[0][1],255,0,0)==0&&pixels(r,t[0][2],0,0,255)==0);
    free(filler);free(buffer);
    printf("PASS 1792 exact RGBA pixels, dedicated over-budget, injected spill OOM fallback and double OOM refusal/recovery\n");
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==9);
    const BOOL force=atoi(argv[7])!=0,candidate=atoi(argv[8])!=0;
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
    CHECK(rhi_metal_pipeline_binding_mode(r,p)==(int32_t)(!force));
    float coords[]={-1,-1,0,1,3,-1,0,1,-1,3,0,1};
    rhi_buffer_t positions,tint;
    rhi_buffer_desc_t bd={sizeof(coords),coords};CHECK(rhi_create_buffer(r,&bd,&positions)==RHI_OK);
    bd=(rhi_buffer_desc_t){METAL_UPLOAD_MAX_BYTES+32,NULL};CHECK(rhi_create_buffer(r,&bd,&tint)==RHI_OK);
    uint8_t white[]={255,255,255,255};rhi_texture_desc_t td={1,1,white};rhi_texture_t picture;CHECK(rhi_create_texture(r,&td,&picture)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler;CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    Draw d={{positions,tint,picture,sampler},{1,1,1,1},1,{0,0,0}};
    rhi_target_t targets[3][4];rhi_texture_t unused;rhi_target_desc_t target_desc={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    for(unsigned j=0;j<3;++j)for(unsigned k=0;k<4;++k)CHECK(rhi_create_target(r,&target_desc,&targets[j][k],&unused)==RHI_OK);
    Method lm=class_getInstanceMethod([s->device class],@selector(newBufferWithLength:options:));
    Method bm=class_getInstanceMethod([s->device class],@selector(newBufferWithBytes:length:options:));CHECK(lm&&bm);
    real_length=method_setImplementation(lm,(IMP)tracked_length);real_bytes=method_setImplementation(bm,(IMP)tracked_bytes);
    CHECK(real_length&&real_bytes);
    int result=scene(r,p,tint,&d,targets,candidate);
    if(!result&&candidate)result=fallbacks(r,p,tint,&d,targets);
    method_setImplementation(lm,real_length);method_setImplementation(bm,real_bytes);
    if(result)return result;
    rhi_shutdown(r);return 0;
}}
