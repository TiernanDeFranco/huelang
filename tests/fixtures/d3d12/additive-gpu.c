#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr,"line %d: %s\n",__LINE__,#x); return 1; } } while (0)
enum { SIDE=32, PIXELS=SIDE*SIDE, MAX_ARTIFACT=16*1024*1024 };
typedef struct { uint32_t texture,sampler,padding[2]; float ink[4]; } Draw;

/* Read the checked offline Hue HDX1 artifact, not HLSL compiled at runtime. */
static uint32_t le32(const uint8_t *p){
    return (uint32_t)p[0] | ((uint32_t)p[1]<<8) | ((uint32_t)p[2]<<16) | ((uint32_t)p[3]<<24);
}
static uint8_t *load_file(const char *path,size_t *len){
    FILE *f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}
    long n=ftell(f);
    if(n<32||n>MAX_ARTIFACT||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    size_t size=(size_t)n;uint8_t *data=(uint8_t *)malloc(size);
    if(!data){fclose(f);return NULL;}
    if(fread(data,1,size,f)!=size){free(data);fclose(f);return NULL;}
    fclose(f);*len=size;return data;
}

static void log_message(void *user,const char *message){
    unsigned *errors=(unsigned *)user;
    fprintf(stderr,"%s\n",message);
    if(strstr(message,"D3D12 validation ERROR"))++*errors;
}

static int render_layers(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,
                         Draw*d,const float clear[4],const float (*inks)[4],unsigned layers){
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,wrong)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,pipeline)==RHI_OK);
    for(unsigned i=0;i<layers;++i){
        memcpy(d->ink,inks[i],sizeof(d->ink));
        CHECK(rhi_push_constants(r,d,sizeof(*d))==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK);
    }
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    return 0;
}

static int compare_rgba8(rhi_t*r,rhi_target_t target,const uint8_t expected[4],unsigned stage){
    uint8_t pixels[PIXELS*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),SIDE*4};
    CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
    for(unsigned i=0;i<PIXELS;++i){
        if(memcmp(pixels+i*4,expected,4)){
            const uint8_t*p=pixels+i*4;
            fprintf(stderr,"RGBA8 stage %u pixel %u is %u %u %u %u, expected %u %u %u %u\n",
                stage,i,p[0],p[1],p[2],p[3],expected[0],expected[1],expected[2],expected[3]);
            return 1;
        }
    }
    return 0;
}
static int rgba8_oracle(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,Draw*d){
    // Use the identical linear UNORM clear, layers, and expected bytes as the
    // independent Metal oracle. Zero alpha deliberately has nonzero color.
    const float clear[4]={32.f/255.f,64.f/255.f,96.f/255.f,16.f/255.f};
    const float inks[4][4]={{1,1,1,0},{1,0,1,64.f/255.f},{0,1,1,128.f/255.f},{1,0,0,1}};
    const uint8_t expected[4][4]={{32,64,96,16},{96,64,160,80},{96,192,255,208},{255,192,255,255}};
    for(unsigned n=1;n<=4;++n){
        CHECK(render_layers(r,target,pipeline,wrong,d,clear,inks,n)==0);
        CHECK(compare_rgba8(r,target,expected[n-1],n)==0);
    }
    return 0;
}

static int hdr_oracle(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipeline,rhi_pipeline_t wrong,Draw*d){
    const float clear[4]={0.25f,0.125f,0.5f,0.125f};
    const float inks[3][4]={{9,6,3,0},{4,2,0.5f,0.25f},{2,4,0.5f,0.5f}};
    // Exact binary16 words, avoiding MSVC's missing _Float16. These represent
    // (0.25,0.125,0.5,0.125), (1.25,0.625,0.625,0.375),
    // (2.25,2.625,0.875,0.875). Values above one are not clipped.
    const uint16_t expected[3][4]={
        {0x3400,0x3000,0x3800,0x3000},
        {0x3d00,0x3900,0x3900,0x3600},
        {0x4080,0x4140,0x3b00,0x3b00}
    };
    for(unsigned n=1;n<=3;++n){
        CHECK(render_layers(r,target,pipeline,wrong,d,clear,inks,n)==0);
        uint16_t pixels[PIXELS*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),SIDE*8};
        CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
        for(unsigned i=0;i<PIXELS;++i){
            if(memcmp(pixels+i*4,expected[n-1],sizeof(expected[0]))){
                const uint16_t*p=pixels+i*4;
                fprintf(stderr,"HDR stage %u pixel %u: %04x %04x %04x %04x\n",n,i,p[0],p[1],p[2],p[3]);
                return 1;
            }
        }
    }
    return 0;
}

static int other_blends(rhi_t*r,rhi_target_t target,rhi_pipeline_t wrong,
                        const rhi_pipeline_desc_t *shader,Draw*d){
    const float clear[4]={32.f/255.f,64.f/255.f,96.f/255.f,16.f/255.f};
    const float inks[3][1][4]={
        {{1,0,1,64.f/255.f}},                /* opaque */
        {{1,0,1,64.f/255.f}},                /* straight */
        {{64.f/255.f,0,64.f/255.f,64.f/255.f}} /* premultiplied */
    };
    const uint8_t expected[3][4]={{255,0,255,64},{88,48,136,76},{88,48,136,76}};
    const uint32_t modes[3]={RHI_BLEND_OPAQUE,RHI_BLEND_STRAIGHT,RHI_BLEND_PREMULTIPLIED};
    for(unsigned i=0;i<3;++i){
        rhi_raster_state_t state={RHI_DEPTH_OFF,0,modes[i],RHI_CULL_NONE,RHI_FRONT_CCW};
        rhi_pipeline_t p=0;CHECK(rhi_create_target_raster_pipeline(r,shader,&state,RHI_TARGET_FORMAT_RGBA8_UNORM,&p)==RHI_OK);
        CHECK(render_layers(r,target,p,wrong,d,clear,inks[i],1)==0);
        CHECK(compare_rgba8(r,target,expected[i],i+5)==0);
        CHECK(rhi_destroy_pipeline(r,p)==RHI_OK);
    }
    return 0;
}

/* Minimal exact-size legacy table wrappers, not claimed real GPU backends.
 * The dispatcher must accept versions 1..10 and not require extension callbacks
 * absent from older tables. Only init/shutdown below are ever invoked. */
static rhi_result_t mock_init(const rhi_device_desc_t *desc,void **state){
    (void)desc;*state=NULL;return RHI_OK;
}
static void mock_shutdown(void *state){(void)state;}
static rhi_result_t mock_identity(const void *state,rhi_cache_identity_t *out){
    *out=*(const rhi_cache_identity_t*)state;return RHI_OK;
}
static rhi_result_t mock_identity_error(const void *state,rhi_cache_identity_t *out){
    *out=*(const rhi_cache_identity_t*)state;return RHI_ERROR_BACKEND;
}
static uint32_t mock_bindless(const void*state){(void)state;return 1;}
static int abi_compatibility(void){
    const size_t sizes[]={
        0,sizeof(rhi_backend_t),offsetof(rhi_backend_ext_t,texture_chain),
        offsetof(rhi_backend_ext_t,draw_indexed),offsetof(rhi_backend_ext_t,create_raster_pipeline),
        offsetof(rhi_backend_ext_t,update_buffer),offsetof(rhi_backend_ext_t,create_target_raster_pipeline),
        offsetof(rhi_backend_ext_t,spirv_file_reload),offsetof(rhi_backend_ext_t,cache_identity),offsetof(rhi_backend_ext_t,resident_compute),offsetof(rhi_backend_ext_t,compacted_draw),sizeof(rhi_backend_ext_t)
    };
    rhi_backend_ext_t full={0};full.core=*rhi_d3d12_backend();
    full.core.init=mock_init;full.core.shutdown=mock_shutdown;
    const rhi_pipeline_desc_t shader={0};
    const rhi_raster_state_t state={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    SYSTEM_INFO sys;GetSystemInfo(&sys);
    const size_t page=sys.dwPageSize;
    char *memory=VirtualAlloc(NULL,page*2,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);
    DWORD old;CHECK(memory&&VirtualProtect(memory+page,page,PAGE_NOACCESS,&old));
    for(uint32_t v=1;v<=RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION;++v){
        full.core.abi_version=v;
        void *table=memory+page-sizes[v];memcpy(table,&full,sizes[v]);
        rhi_device_desc_t desc={0};desc.backend=(const rhi_backend_t *)table;
        rhi_t *r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
        CHECK((v==1&&rhi_extensions(r)==NULL)||(v>1&&rhi_extensions(r)==table));
        rhi_pipeline_t handle=0;
        CHECK(rhi_create_target_raster_pipeline(r,&shader,&state,RHI_TARGET_FORMAT_RGBA8_UNORM,&handle)==RHI_ERROR_UNSUPPORTED&&!handle);
        rhi_cache_identity_t identity,zero={0};
        memset(&identity,0xa5,sizeof identity);
        CHECK(rhi_cache_identity(r,&identity)==RHI_ERROR_UNSUPPORTED&&!memcmp(&identity,&zero,sizeof identity));
        rhi_resident_limits_t resident,empty={0};memset(&resident,0xa5,sizeof resident);
        CHECK(rhi_resident_limits(r,&resident)==RHI_ERROR_UNSUPPORTED&&!memcmp(&resident,&empty,sizeof resident));
        rhi_shutdown(r);
    }
    CHECK(VirtualFree(memory,0,MEM_RELEASE));
    full.core.abi_version=RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION;
    full.core.is_bindless=mock_bindless;
    full.cache_identity=mock_identity;
    rhi_cache_identity_t valid={0},result,zero={0};
    valid.schema=1;valid.backend=RHI_CACHE_IDENTITY_VULKAN;
    valid.vendor_id=1;valid.device_id=2;valid.api_version=3;valid.driver_implementation=4;
    valid.driver_version=5;valid.driver_conformance=6;valid.bindless=1;valid.pipeline_cache_uuid[0]=7;
    rhi_t fake={0};fake.backend=&full.core;fake.state=&valid;
    CHECK(rhi_cache_identity(&fake,&result)==RHI_OK&&!memcmp(&result,&valid,sizeof result));
    valid.schema=2;memset(&result,0xa5,sizeof result);
    CHECK(rhi_cache_identity(&fake,&result)==RHI_ERROR_UNSUPPORTED&&!memcmp(&result,&zero,sizeof result));
    valid.schema=1;valid.pipeline_cache_uuid[0]=0;
    CHECK(rhi_cache_identity(&fake,&result)==RHI_ERROR_UNSUPPORTED&&!memcmp(&result,&zero,sizeof result));
    valid.pipeline_cache_uuid[0]=7;valid.bindless=0;
    CHECK(rhi_cache_identity(&fake,&result)==RHI_ERROR_UNSUPPORTED&&!memcmp(&result,&zero,sizeof result));
    full.cache_identity=mock_identity_error;memset(&result,0xa5,sizeof result);
    CHECK(rhi_cache_identity(&fake,&result)==RHI_ERROR_BACKEND&&!memcmp(&result,&zero,sizeof result));
    memset(&result,0xa5,sizeof result);
    CHECK(rhi_cache_identity(NULL,&result)==RHI_ERROR_INVALID_ARGUMENT&&!memcmp(&result,&zero,sizeof result));
    CHECK(rhi_cache_identity(&fake,NULL)==RHI_ERROR_INVALID_ARGUMENT);
    full.core.abi_version=RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION+1;
    rhi_device_desc_t desc={0};desc.backend=&full.core;
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_ERROR_UNSUPPORTED&&!r);
    puts("PASS dispatcher accepts exact-size ABI 1-10 tables and rejects unknown ABI");
    return 0;
}

int main(int argc,char **argv){
    CHECK(argc==2);CHECK(abi_compatibility()==0);
    CHECK(rhi_d3d12_backend()->abi_version==RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION);
    size_t len=0;uint8_t *blob=load_file(argv[1],&len);CHECK(blob);
    CHECK(le32(blob)==0x31584448u&&le32(blob+12)==sizeof(Draw)&&le32(blob+16)==2&&le32(blob+28)==1);
    const size_t head=32+2*12;CHECK(len>=head);
    size_t vertex=le32(blob+20),fragment=le32(blob+24);
    CHECK(vertex>=4&&vertex<=len-head&&fragment==len-head-vertex&&fragment>=4);
    CHECK(!memcmp(blob+head,"DXBC",4)&&!memcmp(blob+head+vertex,"DXBC",4));
    rhi_auto_bind_t bindings[2]={{0,0,RHI_RESOURCE_TEXTURE},{4,1,RHI_RESOURCE_SAMPLER}};
    for(unsigned i=0;i<2;++i){
        const uint8_t *b=blob+32+12*i;
        CHECK(le32(b)==bindings[i].push_offset&&le32(b+4)==bindings[i].slot&&le32(b+8)==bindings[i].resource_type);
    }
    rhi_pipeline_desc_t shader={0};
    shader.vertex.backend_data=blob+head;shader.vertex.backend_data_size=vertex;
    shader.fragment.backend_data=blob+head+vertex;shader.fragment.backend_data_size=fragment;
    shader.auto_bind=bindings;shader.auto_bind_count=2;shader.push_size=sizeof(Draw);

    unsigned errors=0;
    rhi_device_desc_t desc={0};desc.backend=rhi_d3d12_backend();desc.enable_validation=1;
    desc.log=log_message;desc.log_user=&errors;
    // This backend has no force-bindful implementation. Explicit refusal
    // cannot silently substitute an unrelated artifact or allocation.
    rhi_t*r=NULL;desc.force_bindful_fallback=1;
    CHECK(rhi_init(&desc,&r)==RHI_ERROR_UNSUPPORTED&&!r);
    desc.force_bindful_fallback=0;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    CHECK(rhi_is_bindless(r)==1);
    rhi_raster_state_t additive={RHI_DEPTH_OFF,0,RHI_BLEND_ADDITIVE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t rgba8=0,hdr=0,invalid=0;
    rhi_raster_state_t bad=additive;bad.blend_mode=RHI_BLEND_ADDITIVE+1;
    CHECK(rhi_create_raster_pipeline(r,&shader,&bad,&invalid)==RHI_ERROR_INVALID_ARGUMENT&&!invalid);
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&additive,RHI_TARGET_FORMAT_RGBA8_UNORM,&rgba8)==RHI_OK&&rgba8);
    CHECK(rhi_create_target_raster_pipeline(r,&shader,&additive,RHI_TARGET_FORMAT_RGBA16_FLOAT,&hdr)==RHI_OK&&hdr);
    const uint8_t white[]={255,255,255,255};
    rhi_texture_desc_t td={1,1,white};rhi_texture_t tex=0;CHECK(rhi_create_texture(r,&td,&tex)==RHI_OK);
    rhi_sampler_desc_t sd={RHI_FILTER_NEAREST,RHI_ADDRESS_CLAMP};rhi_sampler_t sampler=0;CHECK(rhi_create_sampler(r,&sd,&sampler)==RHI_OK);
    Draw draw={tex,sampler,{0,0},{0,0,0,0}};
    rhi_target_desc_t target={SIDE,SIDE,0,RHI_TARGET_FORMAT_RGBA8_UNORM};rhi_target_t a=0,b=0;rhi_texture_t unused=0;
    CHECK(rhi_create_target(r,&target,&a,&unused)==RHI_OK);target.color_format=RHI_TARGET_FORMAT_RGBA16_FLOAT;
    CHECK(rhi_create_target(r,&target,&b,&unused)==RHI_OK);
    CHECK(rgba8_oracle(r,a,rgba8,hdr,&draw)==0);
    CHECK(hdr_oracle(r,b,hdr,rgba8,&draw)==0);
    CHECK(other_blends(r,a,hdr,&shader,&draw)==0);
    CHECK(rhi_destroy_target(r,a)==RHI_OK&&rhi_destroy_target(r,b)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,rgba8)==RHI_OK&&rhi_destroy_pipeline(r,hdr)==RHI_OK);
    CHECK(rhi_destroy_texture(r,tex)==RHI_OK&&rhi_destroy_sampler(r,sampler)==RHI_OK);
    rhi_shutdown(r);free(blob);
    CHECK(errors==0);
    printf("PASS D3D12 additive %u exact RGBA8 and %u exact RGBA16_FLOAT pixels plus %u unchanged blend controls, validation=0\n",4u*PIXELS,3u*PIXELS,3u*PIXELS);
    return 0;
}
