#include <cstdio>
#include <fstream>
#include <vector>
#include <cassert>
#include <cstring>
#include <cmath>
extern "C" {
#include "rhi.h"
#include "rhi_targets.h"
const rhi_backend_t*rhi_d3d12_backend(void);
}
static std::vector<char> load(const char*p){std::ifstream f(p,std::ios::binary);return {std::istreambuf_iterator<char>(f),{}};}
static unsigned validation_errors=0;static void log(void*,const char*m){fprintf(stderr,"%s\n",m);if(strstr(m,"validation ERROR"))++validation_errors;}
#define OK(e) do{auto rc=(e);if(rc!=RHI_OK){fprintf(stderr,"%s: %d\n",#e,rc);return 1;}}while(0)
static uint32_t bits(float f){uint32_t n;memcpy(&n,&f,4);return n;}
int main(int argc,char**argv){if(argc<5){fprintf(stderr,"usage: test mesh_vs.dxil mesh_ps.dxil present_vs.dxil present_ps.dxil [--debug]\n");return 2;}
    auto mesh_vs=load(argv[1]),mesh_ps=load(argv[2]),vs=load(argv[3]),ps=load(argv[4]);assert(!mesh_vs.empty()&&!mesh_ps.empty()&&!vs.empty()&&!ps.empty());
    rhi_device_desc_t d{};d.backend=rhi_d3d12_backend();d.log=log;d.enable_validation=argc>5;rhi_t*r=nullptr;OK(rhi_init(&d,&r));
    rhi_capabilities_t caps{};OK(rhi_capabilities(r,&caps));assert(caps.max_textures==4096&&caps.max_samplers==2048&&caps.max_buffers==3072&&caps.max_frame_uploads==512);
    rhi_target_desc_t hd{64,64,1,RHI_TARGET_FORMAT_RGBA16_FLOAT},sd{64,64,1,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t hdr=0,dst=0;rhi_texture_t ht=0,depth=0,dt=0;OK(rhi_create_target_with_depth(r,&hd,&hdr,&ht,&depth));OK(rhi_create_target(r,&sd,&dst,&dt));
    const float vertices[][8]={{-.25f,-.25f,0,0,0,1,0,0},{.25f,-.25f,0,0,0,1,1,0},{.25f,.25f,0,0,0,1,1,1},{-.25f,.25f,0,0,0,1,0,1}};
    const uint32_t indices[]={0,1,2,0,2,3};
    float params[128]{};for(unsigned i=0;i<2;++i){float*f=params+i*64;for(unsigned j=0;j<4;++j){f[j*5]=1;f[16+j*5]=1;f[48+j*5]=1;}f[60]=i?.5f:-.5f;f[62]=.5f;}
    rhi_buffer_desc_t id{sizeof indices,indices},pd{sizeof params,nullptr},ld{128,nullptr};rhi_buffer_t ib=0,pb=0,lb=0;OK(rhi_create_buffer(r,&id,&ib));OK(rhi_create_buffer(r,&pd,&pb));OK(rhi_create_buffer(r,&ld,&lb));uint8_t green[]={0,255,0,255};rhi_texture_desc_t td{1,1,green};rhi_texture_t tex=0;OK(rhi_create_texture(r,&td,&tex));rhi_sampler_desc_t sampd{RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;OK(rhi_create_sampler(r,&sampd,&sampler));
    rhi_auto_bind_t bind[]={{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_BUFFER},{12,3,RHI_RESOURCE_TEXTURE},{16,4,RHI_RESOURCE_TEXTURE},{20,5,RHI_RESOURCE_SAMPLER}};
    // Reserve low slots with distinct data, then actually bind high handles.
    std::vector<rhi_texture_t> extra_textures(4091);uint8_t red[]={255,0,0,255};rhi_texture_desc_t red_td{1,1,red};
    for(auto &x:extra_textures)OK(rhi_create_texture(r,&red_td,&x));
    auto initial_tex=tex;OK(rhi_create_texture(r,&td,&tex));assert((tex&RHI_HANDLE_SLOT_MASK)==4095);
    std::vector<rhi_sampler_t> extra_samplers(2046);for(auto&x:extra_samplers)OK(rhi_create_sampler(r,&sampd,&x));
    auto initial_sampler=sampler;OK(rhi_create_sampler(r,&sampd,&sampler));assert((sampler&RHI_HANDLE_SLOT_MASK)==2047);
    std::vector<rhi_buffer_t> extra_buffers(3067);rhi_buffer_desc_t small{4,nullptr};for(auto&x:extra_buffers)OK(rhi_create_buffer(r,&small,&x));
    auto initial_pb=pb;OK(rhi_create_buffer(r,&pd,&pb));assert((pb&RHI_HANDLE_SLOT_MASK)==3070);
    rhi_texture_t refusal_tex=99;assert(rhi_create_texture(r,&td,&refusal_tex)==RHI_ERROR_LIMIT&&refusal_tex==0);
    rhi_sampler_t refusal_sampler=99;assert(rhi_create_sampler(r,&sampd,&refusal_sampler)==RHI_ERROR_LIMIT&&refusal_sampler==0);
    rhi_buffer_t last_buffer=0;OK(rhi_create_buffer(r,&small,&last_buffer));assert((last_buffer&RHI_HANDLE_SLOT_MASK)==3071);
    rhi_buffer_t refusal_buffer=99;assert(rhi_create_buffer(r,&small,&refusal_buffer)==RHI_ERROR_LIMIT&&refusal_buffer==0);
    printf("bound high descriptor slots: texture %u sampler %u buffer %u\n",tex&RHI_HANDLE_SLOT_MASK,sampler&RHI_HANDLE_SLOT_MASK,pb&RHI_HANDLE_SLOT_MASK);
    rhi_pipeline_desc_t mp{};mp.vertex.backend_data=mesh_vs.data();mp.vertex.backend_data_size=mesh_vs.size();mp.fragment.backend_data=mesh_ps.data();mp.fragment.backend_data_size=mesh_ps.size();mp.push_size=64;mp.auto_bind=bind;mp.auto_bind_count=6;rhi_raster_state_t mr{RHI_DEPTH_LESS,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t mesh=0;OK(rhi_create_target_raster_pipeline(r,&mp,&mr,RHI_TARGET_FORMAT_RGBA16_FLOAT,&mesh));
    rhi_auto_bind_t b{0,0,RHI_RESOURCE_TEXTURE};rhi_pipeline_desc_t p{};p.vertex.backend_data=vs.data();p.vertex.backend_data_size=vs.size();p.fragment.backend_data=ps.data();p.fragment.backend_data_size=ps.size();p.push_size=4;p.auto_bind=&b;p.auto_bind_count=1;rhi_raster_state_t rs{RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t present=0;OK(rhi_create_target_raster_pipeline(r,&p,&rs,RHI_TARGET_FORMAT_RGBA8_UNORM,&present));
    const float clear[4]={0,0,0,1};rhi_buffer_t old=0;
    for(int f=0;f<6;++f){
        OK(rhi_begin_frame(r));OK(rhi_update_buffer(r,pb,0,params,sizeof params));assert(rhi_update_buffer(r,pb,sizeof params,params,4)==RHI_ERROR_INVALID_ARGUMENT);
        // Non-word padding, a raw SRV and indices in distinct page slices.
        rhi_buffer_t pad=0,dynamic_ib=0;
        OK(rhi_upload_buffer(r,indices,3,&pad));
        OK(rhi_upload_buffer(r,indices,sizeof indices,&dynamic_ib));
        // Grow after earlier copies and index views, then exceed the pool cap.
        static std::vector<unsigned char> large(4*1024*1024+1,0x5a);
        rhi_buffer_t bulk=0;
        OK(rhi_upload_buffer(r,large.data(),f==2?large.size():131073,&bulk));
        rhi_buffer_t vb=0;OK(rhi_upload_buffer(r,vertices,sizeof vertices,&vb));OK(rhi_begin_target(r,hdr,clear));OK(rhi_set_pipeline(r,mesh));
        // The four uploads so far leave exactly 508 frame slots. All must work.
        for(unsigned i=0;i<508;++i){rhi_buffer_t filler=0;OK(rhi_upload_buffer(r,indices,4,&filler));}
        rhi_buffer_t extra_upload=99;assert(rhi_upload_buffer(r,indices,4,&extra_upload)==RHI_ERROR_LIMIT&&extra_upload==0);
        uint32_t words[16]={vb,pb,lb,tex,tex,sampler,0,0,bits(1),bits(1),bits(1),bits(1),1,0,0,0};
        if(old){words[0]=old;assert(rhi_push_constants(r,words,sizeof words)==RHI_ERROR_INVALID_HANDLE);words[0]=vb;}
        OK(rhi_push_constants(r,words,sizeof words));assert(rhi_draw_indexed(r,ib,7,0,0,2,0)==RHI_ERROR_INVALID_ARGUMENT);OK(rhi_set_pipeline(r,mesh));
        assert(rhi_draw_indexed(r,dynamic_ib,6,0,0,2,0)==RHI_ERROR_INVALID_STATE);
        OK(rhi_push_constants(r,words,sizeof words));
        OK(rhi_draw_indexed(r,f%2?dynamic_ib:ib,6,0,0,2,0));OK(rhi_end_target(r));OK(rhi_begin_target(r,dst,clear));OK(rhi_set_pipeline(r,present));OK(rhi_push_constants(r,&ht,4));OK(rhi_draw(r,3,0));OK(rhi_end_target(r));OK(rhi_end_frame(r));old=vb;
        auto stale=sampler;
        OK(rhi_destroy_sampler(r,sampler));
        assert(rhi_destroy_sampler(r,stale)==RHI_ERROR_INVALID_HANDLE);
        OK(rhi_create_sampler(r,&sampd,&sampler));
        assert(stale!=sampler);

    }
    std::vector<unsigned char> pixels(64*64*4);rhi_target_readback_desc_t rb{pixels.data(),pixels.size(),64*4};OK(rhi_target_readback(r,dst,&rb));
    unsigned difference=0,green_count=0;for(unsigned y=0;y<64;++y)for(unsigned x=0;x<64;++x){bool lit=y>=24&&y<40&&((x>=8&&x<24)||(x>=40&&x<56));unsigned i=(y*64+x)*4;difference+=pixels[i]!=0||pixels[i+1]!=(lit?205:0)||pixels[i+2]!=0||pixels[i+3]!=255;green_count+=pixels[i+1]==205;}
    printf("indexed+instanced Perro HueSL mesh: expected 512 green pixels; actual %u; differing pixels %u\n",green_count,difference);
    OK(rhi_begin_frame(r));OK(rhi_begin_target(r,dst,clear));OK(rhi_set_pipeline(r,present));OK(rhi_push_constants(r,&depth,4));OK(rhi_draw(r,3,0));OK(rhi_end_target(r));OK(rhi_end_frame(r));OK(rhi_target_readback(r,dst,&rb));
    unsigned depth_diff=0;for(unsigned y=0;y<64;++y)for(unsigned x=0;x<64;++x){bool lit=y>=24&&y<40&&((x>=8&&x<24)||(x>=40&&x<56));unsigned i=(y*64+x)*4;depth_diff+=pixels[i]!=(lit?157:205)||pixels[i+1]!=0||pixels[i+2]!=0||pixels[i+3]!=255;}
    printf("sampled depth: %u pixel differences\n",depth_diff);difference+=depth_diff;
    for(auto x:extra_textures)OK(rhi_destroy_texture(r,x));OK(rhi_destroy_texture(r,initial_tex));for(auto x:extra_samplers)OK(rhi_destroy_sampler(r,x));OK(rhi_destroy_sampler(r,initial_sampler));for(auto x:extra_buffers)OK(rhi_destroy_buffer(r,x));OK(rhi_destroy_buffer(r,last_buffer));OK(rhi_destroy_buffer(r,initial_pb));
    OK(rhi_destroy_buffer(r,ib));assert(rhi_destroy_buffer(r,ib)==RHI_ERROR_INVALID_HANDLE);OK(rhi_destroy_buffer(r,pb));OK(rhi_destroy_buffer(r,lb));OK(rhi_destroy_texture(r,tex));assert(rhi_destroy_texture(r,tex)==RHI_ERROR_INVALID_HANDLE);OK(rhi_destroy_sampler(r,sampler));assert(rhi_destroy_sampler(r,sampler)==RHI_ERROR_INVALID_HANDLE);OK(rhi_destroy_target(r,hdr));OK(rhi_destroy_target(r,dst));OK(rhi_destroy_pipeline(r,mesh));OK(rhi_destroy_pipeline(r,present));rhi_shutdown(r);return difference||validation_errors?2:0;
}

