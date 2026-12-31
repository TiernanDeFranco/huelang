/* Actual D3D12 HDX from the same HueSL R8 writer and sampler as Vulkan. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
extern unsigned r8_test_images(void);
extern unsigned r8_test_depth_images(void);
extern unsigned r8_test_draws(void);
extern unsigned r8_test_host_ops(void);
extern unsigned r8_test_passes(void);
extern void r8_test_expect_pass(unsigned);
extern int r8_test_target(rhi_t*,rhi_target_t,rhi_texture_t,unsigned);
extern int r8_test_info(rhi_t*);
extern int r8_test_format_support(rhi_t*);
extern unsigned r8_test_blend_supported(rhi_t*);
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t*load(const char*path,size_t*n){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);
    if(l<32||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}
    fclose(f);*n=(size_t)l;return p;
}
static int shader(const uint32_t*p,size_t size,unsigned count,unsigned push,rhi_pipeline_desc_t*out,rhi_auto_bind_t*bindings){
    CHECK(size>=32&&p[0]==0x31584448&&p[3]==push&&p[4]==count&&p[7]==1);
    size_t header=32+count*12u,vs=p[5],ps=p[6];
    CHECK(header<=size&&vs>=32&&vs<=size-header&&ps>=32&&ps==size-header-vs);
    CHECK(!memcmp((const uint8_t*)p+header,"DXBC",4)&&!memcmp((const uint8_t*)p+header+vs,"DXBC",4));
    for(unsigned i=0;i<count;++i)bindings[i]=(rhi_auto_bind_t){p[8+3*i],(uint8_t)p[9+3*i],(uint8_t)p[10+3*i]};
    *out=(rhi_pipeline_desc_t){0};out->auto_bind=bindings;out->auto_bind_count=count;out->push_size=push;
    out->vertex.backend_data=(const uint8_t*)p+header;out->vertex.backend_data_size=vs;
    out->fragment.backend_data=(const uint8_t*)p+header+vs;out->fragment.backend_data_size=ps;return 0;
}
static int check_pixels(rhi_t*r,rhi_target_t small,rhi_target_t rgba,uint32_t mode){
    uint8_t red[21],pixels[3*24];memset(red,0xa5,sizeof red);memset(pixels,0x85,sizeof pixels);
    rhi_target_readback_desc_t rb={red,sizeof red,7};
    CHECK(rhi_target_readback(r,small,&rb)==RHI_OK);
    rb=(rhi_target_readback_desc_t){pixels,sizeof pixels,24};
    CHECK(rhi_target_readback(r,rgba,&rb)==RHI_OK);
    for(unsigned y=0;y<3;++y){
        for(unsigned x=0;x<5;++x){
            uint8_t expected=(uint8_t)(x*31u+y*47u+mode*17u);
            CHECK(red[y*7+x]==expected);
            CHECK(pixels[y*24+4*x]==expected&&pixels[y*24+4*x+1]==0&&pixels[y*24+4*x+2]==0&&pixels[y*24+4*x+3]==255);
        }
        for(unsigned x=5;x<7;++x)CHECK(red[y*7+x]==0xa5);
        for(unsigned x=20;x<24;++x)CHECK(pixels[y*24+x]==0x85);
    }
    return 0;
}
static int exercise(const rhi_pipeline_desc_t*writer,const rhi_pipeline_desc_t*sampler){
    rhi_device_desc_t forced={.backend=rhi_d3d12_backend(),.force_bindful_fallback=1};
    rhi_t*denied=NULL;CHECK(rhi_init(&forced,&denied)==RHI_ERROR_UNSUPPORTED&&!denied);
    rhi_device_desc_t desc={.backend=rhi_d3d12_backend(),.enable_validation=1};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    CHECK(rhi_is_bindless(r)&&(rhi_target_capabilities(r)&RHI_TARGET_CAP_R8_COLOR_ONLY)!=0&&!r8_test_format_support(r));
    const rhi_target_desc_t td={5,3,1,RHI_TARGET_FORMAT_R8_UNORM};
    const rhi_target_desc_t gd={5,3,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t small=99,rgba=0;rhi_texture_t red=99,color=0,depth=99;
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t wrong=99,write=0,sample=0,feedback=0;
    unsigned n=r8_test_images(),dep=r8_test_depth_images();
    CHECK(rhi_create_target_with_depth(r,&td,&small,&red,&depth)==RHI_ERROR_INVALID_ARGUMENT&&!small&&!red&&!depth);
    CHECK(rhi_create_target(r,&td,&small,&red)==RHI_OK&&small&&red&&r8_test_images()==n+1&&r8_test_depth_images()==dep);
    CHECK(!r8_test_target(r,small,red,0));
    CHECK(rhi_target_color_format(r,small)==RHI_TARGET_FORMAT_R8_UNORM);
    CHECK(rhi_create_target_with_depth(r,&gd,&rgba,&color,&depth)==RHI_OK&&color&&depth&&r8_test_depth_images()==dep+1);
    CHECK(rhi_target_color_format(r,rgba)==RHI_TARGET_FORMAT_RGBA8_SRGB);
    CHECK(rhi_destroy_texture(r,red)==RHI_ERROR_INVALID_STATE);
    rs.depth_compare=RHI_DEPTH_ALWAYS;
    CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&wrong)==RHI_ERROR_INVALID_ARGUMENT&&!wrong);
    rs.depth_compare=RHI_DEPTH_OFF;
    CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&write)==RHI_OK);
    CHECK(rhi_create_target_raster_pipeline(r,sampler,&rs,RHI_TARGET_FORMAT_R8_UNORM,&feedback)==RHI_OK);
    CHECK(rhi_create_target_raster_pipeline(r,sampler,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&sample)==RHI_OK);
    rhi_pipeline_t blended=99;rs.blend_mode=RHI_BLEND_STRAIGHT;
    if(r8_test_blend_supported(r)){
        CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&blended)==RHI_OK&&blended);
        CHECK(rhi_destroy_pipeline(r,blended)==RHI_OK);
    }else CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&blended)==RHI_ERROR_UNSUPPORTED&&!blended);
    rs.blend_mode=RHI_BLEND_OPAQUE;
    const rhi_sampler_desc_t sd={RHI_FILTER_LINEAR,RHI_ADDRESS_CLAMP};
    rhi_sampler_t filter=0;CHECK(rhi_create_sampler(r,&sd,&filter)==RHI_OK);
    uint8_t bytes[21];memset(bytes,0xa5,sizeof bytes);rhi_target_readback_desc_t rb={bytes,sizeof bytes,7};
    CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_INVALID_STATE);
    const uint32_t handles[]={red,filter};const float clear[]={0,1,1,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,rgba,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,sample)==RHI_OK);
    unsigned old=r8_test_draws();CHECK(rhi_push_constants(r,handles,8)==RHI_ERROR_INVALID_STATE&&r8_test_draws()==old);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    for(uint32_t mode=0;mode<7;++mode){
        CHECK(rhi_begin_frame(r)==RHI_OK);unsigned host_before=r8_test_host_ops();
        r8_test_expect_pass(1);CHECK(rhi_begin_target(r,small,clear)==RHI_OK);r8_test_expect_pass(0);
        CHECK(rhi_set_pipeline(r,sample)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,feedback)==RHI_OK);
        old=r8_test_draws();CHECK(rhi_push_constants(r,handles,8)==RHI_ERROR_INVALID_STATE&&r8_test_draws()==old);
        CHECK(rhi_set_pipeline(r,write)==RHI_OK&&rhi_push_constants(r,&mode,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK);
        CHECK(rhi_begin_target(r,rgba,clear)==RHI_OK&&rhi_set_pipeline(r,sample)==RHI_OK&&rhi_push_constants(r,handles,8)==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&r8_test_host_ops()==host_before);
        CHECK(rhi_end_frame(r)==RHI_OK);
        if(mode==0||mode==6)CHECK(!r8_test_target(r,small,red,1)&&!check_pixels(r,small,rgba,mode));
    }
    rb.row_pitch=4;CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_INVALID_ARGUMENT);
    rb.row_pitch=7;rb.size=20;CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_LIMIT);
    for(unsigned i=0;i<sizeof bytes;++i)CHECK(bytes[i]==0xa5);
    CHECK(rhi_destroy_target(r,small)==RHI_OK&&rhi_target_color_format(r,small)==UINT32_MAX);
    rhi_target_t reuse=0;rhi_texture_t next=0;
    CHECK(rhi_create_target(r,&td,&reuse,&next)==RHI_OK&&reuse!=small&&next!=red);
    CHECK(!r8_test_target(r,reuse,next,0));
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,rgba,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,sample)==RHI_OK);
    old=r8_test_draws();CHECK(rhi_push_constants(r,handles,8)==RHI_ERROR_INVALID_HANDLE&&r8_test_draws()==old);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_target(r,reuse)==RHI_OK&&rhi_destroy_target(r,rgba)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,write)==RHI_OK&&rhi_destroy_pipeline(r,feedback)==RHI_OK&&rhi_destroy_pipeline(r,sample)==RHI_OK&&rhi_destroy_sampler(r,filter)==RHI_OK);
    /* R8 readback does not require a sampled SRV. A stored clear is valid
     * even when color_state stays RENDER_TARGET after the pass. */
    rhi_target_desc_t nonsampled=td;nonsampled.sampled=0;
    rhi_target_t raw=0;rhi_texture_t none=99;
    CHECK(rhi_create_target(r,&nonsampled,&raw,&none)==RHI_OK&&!none);
    rb=(rhi_target_readback_desc_t){bytes,sizeof bytes,7};
    CHECK(rhi_target_readback(r,raw,&rb)==RHI_ERROR_INVALID_STATE);
    const float half[]={0.5f,1.0f,1.0f,0.0f};
    CHECK(rhi_begin_frame(r)==RHI_OK);
    r8_test_expect_pass(1);CHECK(rhi_begin_target(r,raw,half)==RHI_OK);r8_test_expect_pass(0);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK&&rhi_target_readback(r,raw,&rb)==RHI_OK);
    for(unsigned y=0;y<3;++y)for(unsigned col=0;col<7;++col)CHECK(bytes[y*7+col]==(col<5?128:0xa5));
    CHECK(rhi_destroy_target(r,raw)==RHI_OK);
    CHECK(!r8_test_info(r));
    printf("PASS D3D12 R8: native color-only, 30 exact red and RGBA sampled pixels, seven frames, no host roundtrip between passes, stale/unguarded input denied\n");
    rhi_shutdown(r);return 0;
}
int main(int argc,char**argv){
    CHECK(argc==3);size_t wn,sn;uint32_t*w=load(argv[1],&wn),*s=load(argv[2],&sn);CHECK(w&&s);
    rhi_pipeline_desc_t write,sample;rhi_auto_bind_t bindings[2];
    CHECK(!shader(w,wn,0,4,&write,NULL)&&!shader(s,sn,2,8,&sample,bindings));
    CHECK(bindings[0].resource_type==RHI_RESOURCE_TEXTURE&&bindings[0].push_offset==0&&
          bindings[1].resource_type==RHI_RESOURCE_SAMPLER&&bindings[1].push_offset==4);
    CHECK(!exercise(&write,&sample)&&r8_test_passes()==8);
    free(w);free(s);return 0;
}
