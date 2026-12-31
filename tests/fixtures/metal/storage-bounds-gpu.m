#import <Foundation/Foundation.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"storage bounds line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct {uint32_t handles[4],selection,nested,mode;} Draw;
static int check_pixels(rhi_t*r,rhi_target_t target,const uint8_t expected[4]){
    uint8_t pixels[16*16*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),16*4};
    CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
    for(unsigned i=0;i<16*16;++i)CHECK(!memcmp(pixels+i*4,expected,4));
    return 0;
}
static int begin_draw(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,const Draw*d){
    const float clear[]={0,0,0,1};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK&&rhi_push_constants(r,d,sizeof(*d))==RHI_OK);
    return 0;
}
static int finish_draw(rhi_t*r){
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==7||argc==8);
    NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];
    CHECK(direct&&native);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=argc==8};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    BOOL tier=rhi_is_bindless(r)!=0;
    rhi_metal_shader_t v={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=sizeof(Draw),
        .min_bytes={48,48},.sizes_count=2,.sizes_slots={0,1},.bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t f=v;f.entry=argv[3];f.bindless_entry=argv[6];
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_TEXTURE},{12,3,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t pd={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.auto_bind=bindings,.auto_bind_count=4,.push_size=sizeof(Draw)};
    rhi_pipeline_t pipe=0;CHECK(rhi_create_pipeline(r,&pd,&pipe)==RHI_OK);
    CHECK(rhi_metal_pipeline_binding_mode(r,pipe)==(int)tier);
    const float left_data[]={1,0,0,1, 0,1,0,1, 1,0,0,0,  0,0,1,1, 1,1,0,1, 0,0,0,0};
    // Four extra bytes do not form another 48-byte record. ArrayLength
    // and element bounds must use the actual size and stride.
    const float right_data[]={1,0,1,1, 0,1,1,1, 0,0,0,0, 99};
    rhi_buffer_desc_t bd={sizeof(left_data),left_data};rhi_buffer_t left=0,right=0,short_buffer=0;
    CHECK(rhi_create_buffer(r,&bd,&left)==RHI_OK);
    // Fill the high heap range first. A native Tier 2 device will then
    // allocate a real low-index record alongside the high-index record.
    rhi_buffer_t pad[126];uint32_t pad_word=0;bd=(rhi_buffer_desc_t){sizeof(pad_word),&pad_word};
    for(unsigned i=0;i<126;++i)CHECK(rhi_create_buffer(r,&bd,&pad[i])==RHI_OK);
    bd=(rhi_buffer_desc_t){sizeof(right_data),right_data};CHECK(rhi_create_buffer(r,&bd,&right)==RHI_OK);
    if(tier)CHECK((left&RHI_HANDLE_SLOT_MASK)>=128&&(right&RHI_HANDLE_SLOT_MASK)<128);
    else CHECK((left&RHI_HANDLE_SLOT_MASK)<128&&(right&RHI_HANDLE_SLOT_MASK)>=128);
    for(unsigned i=0;i<126;++i)CHECK(rhi_destroy_buffer(r,pad[i])==RHI_OK);
    bd=(rhi_buffer_desc_t){16,left_data};CHECK(rhi_create_buffer(r,&bd,&short_buffer)==RHI_OK);
    const uint8_t white[]={255,255,255,255};rhi_texture_desc_t td={1,1,white};rhi_texture_t picture=0;
    CHECK(rhi_create_texture(r,&td,&picture)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;
    CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    rhi_target_t target=0;rhi_texture_t unused=0;rhi_target_desc_t target_desc={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    CHECK(rhi_create_target(r,&target_desc,&target,&unused)==RHI_OK);

    struct {uint32_t mode,index,nested;uint8_t color[4];} cases[]={
        {0,0,0,{255,0,0,255}},{0,0,1,{0,255,0,255}},{0,1,0,{0,0,255,255}},{0,1,1,{255,255,0,255}},
        {1,0,0,{255,0,255,255}},{1,0,1,{0,255,255,255}},
        {0,2,0,{0,0,0,0}},{1,1,0,{0,0,0,0}},
        {0,511,0,{0,0,0,0}},{0,512,0,{0,0,0,0}},{0,UINT32_MAX,0,{0,0,0,0}},
        {0,0,2,{0,0,0,0}},{1,0,UINT32_MAX,{0,0,0,0}},
        {2,0,0,{128,64,0,255}},{3,0,0,{0,0,0,0}},{3,1,0,{255,0,255,255}},
        {4,UINT32_MAX,0,{0,0,0,0}},{4,0,0,{255,0,255,255}}
    };
    Draw draw={{left,right,picture,sampler},0,0,0};
    for(unsigned i=0;i<sizeof(cases)/sizeof(cases[0]);++i){
        draw.selection=cases[i].index;draw.nested=cases[i].nested;draw.mode=cases[i].mode;
        CHECK(begin_draw(r,target,pipe,&draw)==0);
        CHECK(rhi_draw(r,3,0)==RHI_OK&&finish_draw(r)==0);
        CHECK(check_pixels(r,target,cases[i].color)==0);
    }
    const uint8_t red[]={255,0,0,255},magenta[]={255,0,255,255};
    draw.selection=draw.nested=draw.mode=0;
    draw.handles[0]=short_buffer;
    CHECK(begin_draw(r,target,pipe,&draw)==0);
    CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_ARGUMENT);
    draw.handles[0]=sampler;CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    // A different valid descriptor must return that exact resource's value.
    draw.handles[0]=right;CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&finish_draw(r)==0);
    CHECK(check_pixels(r,target,magenta)==0);

    // Destroy and reissue the exact old slot before the submitted command is
    // collected. A native heap must retain the previous GPU address and must
    // not mistake a stale handle for the new object's generation.
    draw.handles[0]=left;
    CHECK(begin_draw(r,target,pipe,&draw)==0);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&finish_draw(r)==0);
    CHECK(rhi_destroy_buffer(r,left)==RHI_OK);
    rhi_buffer_t replacement=0;bd=(rhi_buffer_desc_t){sizeof(right_data),right_data};
    CHECK(rhi_create_buffer(r,&bd,&replacement)==RHI_OK);
    CHECK(replacement!=left&&(replacement&RHI_HANDLE_SLOT_MASK)==(left&RHI_HANDLE_SLOT_MASK));
    CHECK(check_pixels(r,target,red)==0);
    CHECK(begin_draw(r,target,pipe,&draw)==0);
    CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    draw.handles[0]=replacement;CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&finish_draw(r)==0);
    CHECK(check_pixels(r,target,magenta)==0);
    rhi_shutdown(r);
    printf("PASS storage bounds 5376 exact RGBA pixels, descriptor slots %u/%u, native=%u\n",left&RHI_HANDLE_SLOT_MASK,right&RHI_HANDLE_SLOT_MASK,(unsigned)tier);
    return 0;
}}
