#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <string.h>
#define CHECK(test) do { if(!(test)){fprintf(stderr,"line %d: %s\n",__LINE__,#test);return 1;} }while(0)
int main(int argc,const char **argv){@autoreleasepool{
    CHECK(argc>=4&&argc<=9);
    BOOL textured=argc>=5,native=argc>=6,forced=argc==7||argc==9;
    NSData *lib=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    CHECK(lib);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=forced};
    rhi_t *r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    id<MTLDevice> device=MTLCreateSystemDefaultDevice();
    BOOL tier2=device.argumentBuffersSupport==MTLArgumentBuffersTier2;
    CHECK(rhi_is_bindless(r)==(tier2&&!forced));
    [device release];
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.bindless==(tier2&&!forced)&&!caps.compute&&caps.upload_capacity>0);
    rhi_metal_shader_t vertex={.library=lib.bytes,.library_size=lib.length,.entry=argv[2],.draw_size=textured?48:16};
    if(textured){vertex.min_bytes[0]=16;vertex.min_bytes[1]=16;vertex.sizes_count=2;vertex.sizes_slots[0]=0;vertex.sizes_slots[1]=1;}
    NSData*nlib=native?[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[5]]]:nil;
    if(native){
        CHECK(nlib);
        vertex.bindless_library=nlib.bytes;vertex.bindless_library_size=nlib.length;vertex.bindless_entry=argc>=8?argv[6]:"hue_bindless_vertex";
    }
    rhi_metal_shader_t fragment=vertex;fragment.entry=argv[3];
    if(native)fragment.bindless_entry=argc>=8?argv[7]:"hue_bindless_fragment";
    rhi_auto_bind_t bindings[]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_TEXTURE},{12,3,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t p={.vertex={.backend_data=&vertex,.backend_data_size=sizeof(vertex)},.fragment={.backend_data=&fragment,.backend_data_size=sizeof(fragment)},.auto_bind=bindings,.auto_bind_count=textured?4:0,.push_size=vertex.draw_size};
    rhi_pipeline_t pipe=0;
    rhi_pipeline_desc_t invalid=p;invalid.depth_test=1;
    CHECK(rhi_create_pipeline(r,&invalid,&pipe)==RHI_OK&&pipe);
    CHECK(rhi_destroy_pipeline(r,pipe)==RHI_OK);
    rhi_raster_state_t bad={RHI_DEPTH_OFF,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    CHECK(rhi_create_raster_pipeline(r,&p,&bad,&pipe)==RHI_ERROR_INVALID_ARGUMENT&&!pipe);
    bad.depth_write=0;bad.blend_mode=RHI_BLEND_ADDITIVE;
    CHECK(rhi_create_raster_pipeline(r,&p,&bad,&pipe)==RHI_ERROR_UNSUPPORTED&&!pipe);
    invalid=p;invalid.push_size=4;
    CHECK(rhi_create_pipeline(r,&invalid,&pipe)==RHI_ERROR_INVALID_ARGUMENT&&!pipe);
    if(native){
        const char*entry=vertex.bindless_entry;vertex.bindless_entry="no_such_native_vertex";
        if(tier2&&!forced)CHECK(rhi_create_pipeline(r,&p,&pipe)==RHI_ERROR_INVALID_ARGUMENT&&!pipe);
        else {CHECK(rhi_create_pipeline(r,&p,&pipe)==RHI_OK&&pipe);CHECK(rhi_destroy_pipeline(r,pipe)==RHI_OK);}
        vertex.bindless_entry=entry;
    }
    CHECK(rhi_create_pipeline(r,&p,&pipe)==RHI_OK&&pipe);
    rhi_target_desc_t target_desc={64,64,1,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t target; rhi_texture_t target_image;
    rhi_target_desc_t unsupported=target_desc;unsupported.color_format=RHI_TARGET_FORMAT_RGBA8_SRGB;
    CHECK(rhi_create_target(r,&unsupported,&target,&target_image)==RHI_ERROR_UNSUPPORTED&&!target&&!target_image);
    CHECK(rhi_create_target(r,&target_desc,&target,&target_image)==RHI_OK);
    CHECK(rhi_target_texture(r,target)==target_image);
    CHECK(rhi_destroy_texture(r,target_image)==RHI_ERROR_INVALID_HANDLE);
    unsigned char pixels[64*64*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),64*4};
    rhi_target_readback_desc_t short_rd={pixels,sizeof(pixels)-1,64*4};
    CHECK(rhi_target_readback(r,target,&short_rd)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_target_readback(r,target,&rd)==RHI_ERROR_INVALID_STATE);
    float coords[12]={-1,-1,0,1,3,-1,0,1,-1,3,0,1},tint[4]={1,0.5,1,1},ink[4]={1,0.25,0.5,1};
    rhi_buffer_t short_buffer=0,colour=0,old_upload=0,colour2=0;rhi_texture_t picture=0,picture2=0;rhi_sampler_t sampler=0,sampler2=0;
    if(textured){
        rhi_buffer_desc_t bd={sizeof(tint),tint};CHECK(rhi_create_buffer(r,&bd,&colour)==RHI_OK);
        float second[4]={0.5,1,0.5,1};bd.data=second;
        CHECK(rhi_create_buffer(r,&bd,&colour2)==RHI_OK);
        bd.size=4;CHECK(rhi_create_buffer(r,&bd,&short_buffer)==RHI_OK);
        unsigned char rgba[4]={255,0,255,255};rhi_texture_desc_t td={1,1,rgba};CHECK(rhi_create_texture(r,&td,&picture)==RHI_OK);
        rgba[0]=0;rgba[1]=255;
        CHECK(rhi_create_texture(r,&td,&picture2)==RHI_OK);
        rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
        sd.filter=RHI_FILTER_LINEAR;CHECK(rhi_create_sampler(r,&sd,&sampler2)==RHI_OK);
    }
    struct {uint32_t handles[4];float ink[4];uint32_t selection,padding[3];} payload={{0,colour,picture,sampler},{0.5,1,1,1},0,{0,0,0}};
    const float clear[]={0,0,0,1};
    for(unsigned pass=0;pass<4;++pass){
        CHECK(rhi_begin_frame(r)==RHI_OK);
        CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
        CHECK(rhi_set_pipeline(r,pipe)==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_push_constants(r,ink,4)==RHI_ERROR_INVALID_ARGUMENT);
        if(textured){
            rhi_buffer_t upload=0;CHECK(rhi_upload_buffer(r,coords,sizeof(coords),&upload)==RHI_OK);
            payload.handles[0]=short_buffer;
            CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);
            CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_ARGUMENT);
            if(old_upload){payload.handles[0]=old_upload;CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);}
            payload.handles[0]=upload;payload.selection=pass==3?1:0;old_upload=upload;
            payload.handles[1]=pass==1?colour2:colour;
            payload.handles[2]=pass==1?picture2:picture;
            payload.handles[3]=pass==1?sampler2:sampler;
            CHECK(rhi_push_constants(r,&payload,sizeof(payload))==RHI_OK);
        }else CHECK(rhi_push_constants(r,ink,sizeof(ink))==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK);CHECK(rhi_end_frame(r)==RHI_OK);
        CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
        for(unsigned i=0;i<64*64;++i){unsigned char *c=pixels+i*4;CHECK(textured?(pass==3?(!c[0]&&!c[1]&&!c[2]&&!c[3]):(pass==1?(c[0]==0&&c[1]==255&&c[2]==128&&c[3]==255):(c[0]==128&&c[1]==0&&c[2]==255&&c[3]==255))):(c[0]==255&&c[1]==64&&c[2]==128&&c[3]==255));}
    }
    CHECK(rhi_destroy_target(r,target)==RHI_OK);
    CHECK(rhi_target_readback(r,target,&rd)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_pipeline(r,pipe)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,pipe)==RHI_ERROR_INVALID_HANDLE);
    if(textured){CHECK(rhi_destroy_buffer(r,colour)==RHI_OK);CHECK(rhi_destroy_buffer(r,short_buffer)==RHI_OK);CHECK(rhi_destroy_texture(r,picture)==RHI_OK);CHECK(rhi_destroy_sampler(r,sampler)==RHI_OK);CHECK(rhi_destroy_buffer(r,colour2)==RHI_OK);CHECK(rhi_destroy_texture(r,picture2)==RHI_OK);CHECK(rhi_destroy_sampler(r,sampler2)==RHI_OK);}
    CHECK(rhi_begin_frame(r)==RHI_OK);
    rhi_pass_desc_t swap_pass={{0,0,0,1}};
    CHECK(rhi_begin_pass(r,&swap_pass)==RHI_ERROR_UNSUPPORTED);
    rhi_shutdown(r);printf("PASS generic Metal RHI 16384 exact RGBA pixels mode=%s Tier2=%u\n",native&&tier2&&!forced?"native argument tables":"direct",(unsigned)tier2);return 0;
}}
