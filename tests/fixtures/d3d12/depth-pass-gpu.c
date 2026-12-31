/* Actual D3D12 HDX from the same HueSL R8 writer and sampler as Vulkan. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
extern unsigned depth_test_images(void),depth_test_depth_images(void),depth_test_draws(void),depth_test_host_ops(void),depth_test_queries(void);
extern void depth_test_expect(unsigned,unsigned);
extern void depth_test_caps(rhi_t*,uint32_t);
extern int depth_test_formats(rhi_t*),depth_test_finish(rhi_t*);
extern int depth_test_target(rhi_t*,rhi_target_t,rhi_target_t,rhi_texture_t,rhi_texture_t,rhi_texture_t,unsigned,unsigned);
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t*load(const char*path,size_t*n){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);
    if(l<32||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}
    fclose(f);*n=(size_t)l;return p;
}
static int shader(const uint32_t*p,size_t size,uint32_t magic,unsigned count,unsigned push,rhi_pipeline_desc_t*out,rhi_auto_bind_t*bindings){
    CHECK(size>=32&&p[0]==magic&&p[3]==push&&p[4]==count&&p[7]==1);
    size_t header=32+count*12u,vs=p[5],ps=p[6];
    CHECK(header<=size&&vs>=32&&vs<=size-header&&ps>=32&&ps==size-header-vs);
    CHECK(!memcmp((const uint8_t*)p+header,"DXBC",4)&&!memcmp((const uint8_t*)p+header+vs,"DXBC",4));
    for(unsigned i=0;i<count;++i)bindings[i]=(rhi_auto_bind_t){p[8+3*i],(uint8_t)p[9+3*i],(uint8_t)p[10+3*i]};
    *out=(rhi_pipeline_desc_t){0};out->auto_bind=bindings;out->auto_bind_count=count;out->push_size=push;
    out->vertex.backend_data=(const uint8_t*)p+header;out->vertex.backend_data_size=vs;
    out->fragment.backend_data=(const uint8_t*)p+header+vs;out->fragment.backend_data_size=ps;return 0;
}
static int check_pixels(rhi_t*r,rhi_target_t small,rhi_target_t hdr){
    uint8_t red[4*7];uint16_t pixels[7*40];memset(red,0xa5,sizeof red);memset(pixels,0xa5,sizeof pixels);
    rhi_target_readback_desc_t rb={red,sizeof red,7};CHECK(rhi_target_readback(r,small,&rb)==RHI_OK);
    rb=(rhi_target_readback_desc_t){(uint8_t*)pixels,sizeof pixels,80};CHECK(rhi_target_readback(r,hdr,&rb)==RHI_OK);
    for(unsigned y=0;y<4;++y){for(unsigned x=0;x<5;++x)CHECK(red[y*7+x]==(x%2?64:191));
        for(unsigned x=5;x<7;++x)CHECK(red[y*7+x]==0xa5);}
    for(unsigned y=0;y<7;++y){for(unsigned x=0;x<9;++x){const uint16_t*q=pixels+y*40+x*4;
        CHECK(q[0]==0&&q[1]==((x%2==0&&(x/2)%2)?0x3c00:0)&&
              q[2]==((x%2==0&&(x/2)%2==0)?0x3c00:0)&&q[3]==0x3c00);}
        for(unsigned x=36;x<40;++x)CHECK(pixels[y*40+x]==0xa5a5);}
    return 0;
}
static int exercise(const rhi_pipeline_desc_t*prepass,const rhi_pipeline_desc_t*ao,const rhi_pipeline_desc_t*hdr_shader){
    rhi_device_desc_t forced={.backend=rhi_d3d12_backend(),.force_bindful_fallback=1};
    rhi_t*denied=NULL;CHECK(rhi_init(&forced,&denied)==RHI_ERROR_UNSUPPORTED&&!denied);
    rhi_device_desc_t desc={.backend=rhi_d3d12_backend(),.enable_validation=1};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r&&rhi_is_bindless(r));
    const uint32_t all=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_DEPTH_ONLY_D32|RHI_TARGET_CAP_LOAD_PRESERVE;
    CHECK(rhi_target_capabilities(r)==all&&!depth_test_formats(r));
    const rhi_target_desc_t big={9,7,1,RHI_TARGET_FORMAT_RGBA16_FLOAT},half={5,4,1,RHI_TARGET_FORMAT_R8_UNORM};
    rhi_target_t target=0,small=0;rhi_texture_t color=0,depth=0,red=0;
    unsigned n=depth_test_images(),dep=depth_test_depth_images();
    CHECK(rhi_create_target_with_depth(r,&big,&target,&color,&depth)==RHI_OK&&target&&color&&depth);
    CHECK(rhi_create_target(r,&half,&small,&red)==RHI_OK&&small&&red&&depth_test_images()==n+3&&depth_test_depth_images()==dep+1);
    CHECK(!depth_test_target(r,target,small,color,depth,red,0,0));
    rhi_raster_state_t rs={RHI_DEPTH_LESS,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t d=0,aw=0,hw=0,bad=99;
    depth_test_caps(r,all&~RHI_TARGET_CAP_DEPTH_ONLY_D32);
    CHECK(rhi_create_target_raster_pipeline(r,prepass,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&bad)==RHI_ERROR_UNSUPPORTED&&!bad);
    depth_test_caps(r,all);
    CHECK(rhi_create_target_raster_pipeline(r,prepass,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&d)==RHI_OK&&d);
    rs.depth_compare=RHI_DEPTH_OFF;rs.depth_write=0;
    CHECK(rhi_create_target_raster_pipeline(r,ao,&rs,RHI_TARGET_FORMAT_R8_UNORM,&aw)==RHI_OK&&aw);
    rs.depth_compare=RHI_DEPTH_LESS;
    CHECK(rhi_create_target_raster_pipeline(r,hdr_shader,&rs,RHI_TARGET_FORMAT_RGBA16_FLOAT,&hw)==RHI_OK&&hw);
    /* Actual depth-only fixture: alpha0 draw discarded everywhere before a
     * second opaque-alpha draw writes .25 only on odd columns (camera fade). */
    const float cut[]={-1,-1,0.125f,1,3,-1,0.125f,1,-1,3,0.125f,1};
    const float keep[]={-1,-1,0.25f,1,3,-1,0.25f,1,-1,3,0.25f,1};
    const uint32_t transparent[]={0x00000000u,0x00800001u},opaque[]={0xff000000u,0x00800001u};
    const rhi_buffer_desc_t buffers[]={{sizeof cut,cut},{sizeof keep,keep},{sizeof transparent,transparent},{sizeof opaque,opaque}};
    rhi_buffer_t b[4]={0};for(unsigned i=0;i<4;++i)CHECK(rhi_create_buffer(r,&buffers[i],&b[i])==RHI_OK&&b[i]);
    const rhi_target_pass_desc_t dc={RHI_ATTACHMENT_OMIT,RHI_ATTACHMENT_CLEAR,{0},0.75f},dl={RHI_ATTACHMENT_OMIT,RHI_ATTACHMENT_LOAD,{0},0};
    const rhi_target_pass_desc_t ac={RHI_ATTACHMENT_CLEAR,RHI_ATTACHMENT_OMIT,{0,0,0,1},0},al={RHI_ATTACHMENT_LOAD,RHI_ATTACHMENT_OMIT,{0},0};
    const rhi_target_pass_desc_t hc={RHI_ATTACHMENT_CLEAR,RHI_ATTACHMENT_LOAD,{0,0,0,1},0},hl={RHI_ATTACHMENT_LOAD,RHI_ATTACHMENT_LOAD,{0},0};
    for(unsigned f=0;f<7;++f){
        CHECK(rhi_begin_frame(r)==RHI_OK);unsigned host_before=depth_test_host_ops(),query_before=depth_test_queries();
        if(!f){CHECK(rhi_begin_target_pass(r,target,&dl)==RHI_ERROR_INVALID_STATE);
            CHECK(rhi_begin_target_pass(r,target,&hc)==RHI_ERROR_INVALID_STATE);
            CHECK(rhi_begin_target_pass(r,small,&al)==RHI_ERROR_INVALID_STATE);}
        depth_test_expect(0,1);
        CHECK(rhi_begin_target_pass(r,target,&dc)==RHI_OK);
        CHECK(rhi_set_pipeline(r,hw)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,aw)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,d)==RHI_OK);
        const uint32_t cut_draw[]={b[0],b[2],0},keep_draw[]={b[1],b[3],1};
        CHECK(rhi_push_constants(r,cut_draw,sizeof cut_draw)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_push_constants(r,keep_draw,sizeof keep_draw)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&!depth_test_target(r,target,small,color,depth,red,f!=0,1));
        if(!f)CHECK(rhi_begin_target_pass(r,target,&hl)==RHI_ERROR_INVALID_STATE);
        depth_test_expect(0,2);CHECK(rhi_begin_target_pass(r,target,&dl)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        depth_test_expect(1,0);CHECK(rhi_begin_target_pass(r,small,&ac)==RHI_OK);
        CHECK(rhi_set_pipeline(r,d)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,aw)==RHI_OK);
        unsigned old=depth_test_draws();
        if(!f){CHECK(rhi_push_constants(r,&color,4)==RHI_ERROR_INVALID_STATE&&depth_test_draws()==old);}
        CHECK(rhi_push_constants(r,&red,4)==RHI_ERROR_INVALID_STATE&&depth_test_draws()==old);
        CHECK(rhi_push_constants(r,&depth,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        depth_test_expect(2,0);CHECK(rhi_begin_target_pass(r,small,&al)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        depth_test_expect(1,2);CHECK(rhi_begin_target_pass(r,target,&hc)==RHI_OK);
        CHECK(rhi_set_pipeline(r,d)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,hw)==RHI_OK);
        old=depth_test_draws();CHECK(rhi_push_constants(r,&depth,4)==RHI_ERROR_INVALID_STATE&&depth_test_draws()==old);
        CHECK(rhi_push_constants(r,&red,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        depth_test_expect(2,2);CHECK(rhi_begin_target_pass(r,target,&hl)==RHI_OK&&rhi_end_target(r)==RHI_OK);depth_test_expect(0,0);
        CHECK(!depth_test_target(r,target,small,color,depth,red,1,1));
        CHECK(depth_test_images()==n+3&&depth_test_depth_images()==dep+1&&depth_test_host_ops()==host_before&&depth_test_queries()==query_before);
        CHECK(rhi_end_frame(r)==RHI_OK);
        if(f==0||f==6)CHECK(!check_pixels(r,small,target));
    }
    /* Explicit pass must not substitute ordinary private depth. */
    rhi_target_t private_target=0;rhi_texture_t private_color=0;
    CHECK(rhi_create_target(r,&big,&private_target,&private_color)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target_pass(r,private_target,&dc)==RHI_ERROR_UNSUPPORTED);
    const float clear[]={0,0,0,1};CHECK(rhi_begin_target(r,private_target,clear)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_target(r,private_target)==RHI_OK);
    CHECK(rhi_destroy_target(r,small)==RHI_OK&&rhi_target_color_format(r,small)==UINT32_MAX);
    rhi_target_t reuse=0;rhi_texture_t next=0;CHECK(rhi_create_target(r,&half,&reuse,&next)==RHI_OK&&reuse!=small&&next!=red);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target_pass(r,small,&ac)==RHI_ERROR_INVALID_HANDLE&&rhi_begin_target_pass(r,reuse,&al)==RHI_ERROR_INVALID_STATE&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_target(r,reuse)==RHI_OK&&rhi_destroy_target(r,target)==RHI_OK);
    /* Unsampled R8 LOAD retains actual contents even while the native color
     * stays in RENDER_TARGET rather than a shader-resource state. */
    const rhi_target_desc_t unsampled={5,4,0,RHI_TARGET_FORMAT_R8_UNORM};
    rhi_target_t plain=0;rhi_texture_t none=99;
    CHECK(rhi_create_target(r,&unsampled,&plain,&none)==RHI_OK&&plain&&!none);
    rhi_target_pass_desc_t red_clear=ac;red_clear.color_clear[0]=1.0f;
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target_pass(r,plain,&al)==RHI_ERROR_INVALID_STATE&&
          rhi_begin_target_pass(r,plain,&red_clear)==RHI_OK&&rhi_end_target(r)==RHI_OK&&
          rhi_begin_target_pass(r,plain,&al)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    uint8_t bytes[28];memset(bytes,0xa5,sizeof bytes);rhi_target_readback_desc_t rb={bytes,sizeof bytes,7};
    CHECK(rhi_target_readback(r,plain,&rb)==RHI_OK);
    for(unsigned y=0;y<4;++y){for(unsigned x=0;x<5;++x)CHECK(bytes[y*7+x]==255);for(unsigned x=5;x<7;++x)CHECK(bytes[y*7+x]==0xa5);}
    CHECK(rhi_destroy_target(r,plain)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,d)==RHI_OK&&rhi_destroy_pipeline(r,aw)==RHI_OK&&rhi_destroy_pipeline(r,hw)==RHI_OK);
    for(unsigned i=0;i<4;++i)CHECK(rhi_destroy_buffer(r,b[i])==RHI_OK);
    CHECK(!depth_test_finish(r));
    puts("PASS D3D12 depth-only alpha/fade, same D32 half-ceil R8 and HDR LOAD, 40 red and 126 half4 pixels, no host ops or extra depth in chain; debug queue clean");
    rhi_shutdown(r);return 0;
}
int main(int argc,char**argv){
    CHECK(argc==4);size_t pn,an,hn;uint32_t*p=load(argv[1],&pn),*a=load(argv[2],&an),*h=load(argv[3],&hn);CHECK(p&&a&&h);
    rhi_pipeline_desc_t pre,ao,hdr;rhi_auto_bind_t pb[2],ab[1],hb[1];
    CHECK(!shader(p,pn,0x31444448,2,12,&pre,pb)&&!shader(a,an,0x31584448,1,4,&ao,ab)&&!shader(h,hn,0x31584448,1,4,&hdr,hb));
    CHECK(pb[0].resource_type==RHI_RESOURCE_BUFFER&&pb[0].push_offset==0&&pb[1].resource_type==RHI_RESOURCE_BUFFER&&pb[1].push_offset==4);
    CHECK(ab[0].resource_type==RHI_RESOURCE_TEXTURE&&ab[0].push_offset==0&&hb[0].resource_type==RHI_RESOURCE_TEXTURE&&hb[0].push_offset==0);
    CHECK(!exercise(&pre,&ao,&hdr));
    free(p);free(a);free(h);return 0;
}
