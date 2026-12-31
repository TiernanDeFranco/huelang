/* Native GPU regression for the fixed map and real preceding/subsequent raster. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"compute line %d: %s\n",__LINE__,#x);return 1;}}while(0)
extern int hue_test_compute_completion_protocol(void);
extern int hue_test_compute_graphics_queue_gate(rhi_t*,uint32_t,const uint32_t*,uint32_t*,uint32_t);
static uint32_t oracle(uint32_t v,uint32_t i){uint32_t a=v*3u+i;return a^(a>>16);}
static uint32_t le32(const unsigned char*p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
static unsigned char*load(const char*path,size_t*len){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long n=ftell(f);
    if(n<32||n>16*1024*1024||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    unsigned char*b=malloc((size_t)n);if(!b){fclose(f);return NULL;}
    if(fread(b,1,(size_t)n,f)!=(size_t)n){free(b);fclose(f);return NULL;}
    fclose(f);*len=(size_t)n;return b;
}
static int draw_target(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,uint32_t mode){
    const float clear[]={0,0,0,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK&&rhi_push_constants(r,&mode,4)==RHI_OK);
    CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}
static int pixels_ok(rhi_t*r,rhi_target_t target,unsigned mode){
    const unsigned expected[2][4]={{137,188,225,64},{225,137,188,128}};
    uint8_t pixels[160];memset(pixels,165,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};
    CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y){for(unsigned x=0;x<28;++x)CHECK(abs((int)pixels[y*32+x]-(int)expected[mode][x%4])<=1);
        for(unsigned x=28;x<32;++x)CHECK(pixels[y*32+x]==165);}
    return 0;
}
static unsigned validation_errors;
static void logger(void*user,const char*message){(void)user;if(strstr(message,"validation ERROR"))++validation_errors;fprintf(stderr,"%s\n",message);}
int main(int argc,char**argv){
    CHECK(argc==3&&hue_test_compute_completion_protocol()==0);
    size_t bytes=0,raster_bytes=0;unsigned char*blob=load(argv[1],&bytes),*raster=load(argv[2],&raster_bytes);
    CHECK(blob&&raster&&le32(blob)==0x31434448u&&le32(blob+4)==bytes-20&&le32(blob+8)==7u);
    uint32_t*words=(uint32_t*)blob;
    CHECK(le32(raster)==0x31584448u&&le32(raster+12)==4&&!le32(raster+16)&&le32(raster+28)==1);
    size_t vs=le32(raster+20),ps=le32(raster+24);
    CHECK(vs>=4&&vs<=raster_bytes-32&&ps==raster_bytes-32-vs&&ps>=4);
    rhi_pipeline_desc_t graphics={0};graphics.push_size=4;
    graphics.vertex.backend_data=raster+32;graphics.vertex.backend_data_size=vs;
    graphics.fragment.backend_data=raster+32+vs;graphics.fragment.backend_data_size=ps;
    rhi_device_desc_t desc={0};desc.backend=rhi_d3d12_backend();desc.enable_validation=1;desc.log=logger;
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.compute&&caps.max_workgroup_size==256&&caps.max_workgroups==65535);
    rhi_cache_identity_t gpu; rhi_result_t identity_status=rhi_cache_identity(r,&gpu);
    CHECK(identity_status==RHI_OK&&(gpu.feature_flags&RHI_CACHE_FEATURE_COMPUTE)!=0);
    uint32_t kernel=123,other=123;
    CHECK(rhi_create_compute(r,words,bytes-4,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);
    CHECK(rhi_create_compute(r,words,bytes,8,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);
    words[2]=8;CHECK(rhi_create_compute(r,words,bytes,8,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[2]=7;
    words[0]^=1;CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[0]^=1;
    words[3]=2;CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[3]=1;
    words[4]=1;CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[4]=0;
    CHECK(rhi_create_compute(r,words,bytes,7,65535*7+1,&other)==RHI_ERROR_UNSUPPORTED&&!other);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&kernel)==RHI_OK&&kernel);
    rhi_t*foreign=NULL;uint32_t foreign_kernel=0;
    CHECK(rhi_init(&desc,&foreign)==RHI_OK&&rhi_create_compute(foreign,words,bytes,7,57,&foreign_kernel)==RHI_OK&&foreign_kernel!=kernel);
    CHECK((foreign_kernel&RHI_HANDLE_SLOT_MASK)==(kernel&RHI_HANDLE_SLOT_MASK));
    uint32_t input[58],output[58];
    for(uint32_t i=0;i<58;++i){input[i]=i*UINT32_C(2654435761)+UINT32_MAX;output[i]=0xdeadbeef;}
    CHECK(rhi_destroy_compute(r,foreign_kernel)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_run_compute(r,foreign_kernel,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_run_compute(foreign,kernel,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_compute(foreign,foreign_kernel)==RHI_OK);rhi_shutdown(foreign);
    CHECK(rhi_run_compute(r,kernel,input,output,58)==RHI_ERROR_LIMIT);
    for(unsigned i=0;i<58;++i)CHECK(output[i]==0xdeadbeef);
    CHECK(rhi_run_compute(r,kernel,NULL,NULL,0)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_run_compute(r,kernel,input,output,57)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_STATE&&!other);
    CHECK(rhi_destroy_compute(r,kernel)==RHI_ERROR_INVALID_STATE);
    const rhi_backend_ext_t*ext=rhi_extensions(r);
    void*state=(void*)rhi_backend_state_if(r,rhi_d3d12_backend());
    CHECK(ext&&state);
    // Even the private callbacks refuse a graphics recording in progress.
    CHECK(ext->compute_run(state,kernel,input,output,57)==RHI_ERROR_INVALID_STATE);
    CHECK(ext->compute_create(state,words,bytes,7,57,&other)==RHI_ERROR_INVALID_STATE&&!other);
    CHECK(ext->compute_destroy(state,kernel)==RHI_ERROR_INVALID_STATE);
    for(unsigned i=0;i<58;++i)CHECK(output[i]==0xdeadbeef);
    CHECK(rhi_end_frame(r)==RHI_OK);
    const uint32_t runs[]={57,1,8,56,7,57};unsigned terms=0;
    for(unsigned pass=0;pass<sizeof(runs)/sizeof(runs[0]);++pass){
        for(uint32_t i=0;i<58;++i){input[i]^=UINT32_C(987654321)+pass;output[i]=0xdeadbeef;}
        CHECK(rhi_run_compute(r,kernel,input,output,runs[pass])==RHI_OK);
        for(uint32_t i=0;i<runs[pass];++i)CHECK(output[i]==oracle(input[i],i));
        for(uint32_t i=runs[pass];i<58;++i)CHECK(output[i]==0xdeadbeef);
        terms+=runs[pass];
    }
    uint32_t expected[57];for(uint32_t i=0;i<57;++i)expected[i]=oracle(input[i],i);
    CHECK(rhi_run_compute(r,kernel,input,input,57)==RHI_OK&&!memcmp(input,expected,sizeof expected));terms+=57;
    // Real preceding raster, then queue gate and compute with no intervening
    // graphics readback/wait, then real subsequent raster.
    rhi_target_desc_t td={7,5,0,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t target=0;rhi_texture_t unused=0;
    CHECK(rhi_create_target(r,&td,&target,&unused)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t pipe=0;
    CHECK(rhi_create_target_raster_pipeline(r,&graphics,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&pipe)==RHI_OK);
    CHECK(!draw_target(r,target,pipe,0));
    CHECK(!hue_test_compute_graphics_queue_gate(r,kernel,input,output,57));
    for(uint32_t i=0;i<57;++i)CHECK(output[i]==oracle(input[i],i));terms+=57;
    CHECK(!pixels_ok(r,target,0)&&!draw_target(r,target,pipe,1)&&!pixels_ok(r,target,1));
    CHECK(rhi_destroy_pipeline(r,kernel)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_run_compute(r,pipe,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_compute(r,kernel)==RHI_OK);
    CHECK(rhi_run_compute(r,kernel,input,output,57)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_compute(r,kernel)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_OK&&other!=kernel);
    uint32_t zero=0;rhi_buffer_desc_t bd={sizeof zero,&zero};rhi_buffer_t buffer=0;
    CHECK(rhi_create_buffer(r,&bd,&buffer)==RHI_OK);
    CHECK(rhi_run_compute(r,buffer,input,output,1)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_buffer(r,other)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,buffer)==RHI_OK&&rhi_destroy_compute(r,other)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,pipe)==RHI_OK&&rhi_destroy_target(r,target)==RHI_OK);
    rhi_shutdown(r);free(blob);free(raster);CHECK(!validation_errors);
    printf("PASS native D3D12 fixed compute %u exact u32 outputs, width7, 70 sRGB raster pixels, validation=0\n",terms);
    return 0;
}
