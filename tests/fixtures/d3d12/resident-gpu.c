/* Native renderer-neutral core + real D3D12 resident provider witness. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include "rhi_resident_packet.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
/* Separate C++ test-only provider TU introspects queue and frame state. */
extern unsigned hue_test_resident_cursor(rhi_t*);
extern int hue_test_resident_snapshot(rhi_t*,int);
extern int hue_test_resident_pass_guard(rhi_t*,rhi_pipeline_t,const rhi_buffer_t*,uint32_t,uint32_t);
extern int hue_test_resident_slot_restore(rhi_t*,rhi_buffer_t);
extern int hue_test_resident_collect(rhi_t*);
extern int hue_test_resident_creation_failure(void);
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t*load(const char*name,size_t*n){FILE*f=fopen(name,"rb");if(!f)return NULL;if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);if(l<20||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}fclose(f);*n=(size_t)l;return p;}
static unsigned srgb(float x){float y=x<=.0031308f?12.92f*x:1.055f*powf(x,1.f/2.4f)-.055f;return (unsigned)(y*255+.5f);}
static int malformed(rhi_t*r,const uint32_t*code,size_t n){
    uint32_t *copy=malloc(n);CHECK(copy);rhi_pipeline_t p=99;
    // The raw PSV metadata independently establishes roles and coordinates,
    // but not the source array stride/count. Structural byte checks remain.
    memcpy(copy,code,n);copy[12]--;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);copy[9]=3;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);copy[3]=8;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    const size_t start=8+7*code[5];uint8_t*dx=(uint8_t*)(copy+start);memcpy(copy,code,n);
    uint32_t parts=copy[start+7];size_t row=0;for(uint32_t i=0;i<parts;++i){uint32_t at=copy[start+8+i];if(!memcmp(dx+at,"PSV0",4)){row=at+8+12+*(uint32_t*)(dx+at+8);break;}}CHECK(row);
    // Mutate only actual native coordinate metadata. No invalid DXIL reaches GPU.
    *(uint32_t*)(dx+row+4)=1;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);*(uint32_t*)(dx+row+16)=12;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);copy[start+8]=4;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    free(copy);return 0;
}
static void log_message(void*u,const char*m){unsigned*err=u;if(strstr(m,"D3D12 validation ERROR"))++*err;fprintf(stderr,"%s\n",m);}
static int exercise(const uint32_t*a,size_t an,const uint32_t*b,size_t bn,const uint32_t*g,size_t gn,const uint32_t*wrong,size_t wrongn){
    rhi_device_desc_t forced={.backend=rhi_d3d12_backend(),.force_bindful_fallback=1};rhi_t*denied=NULL;CHECK(rhi_init(&forced,&denied)==RHI_ERROR_UNSUPPORTED&&!denied);
    unsigned errors=0;rhi_device_desc_t d={.backend=rhi_d3d12_backend(),.enable_validation=1,.log=log_message,.log_user=&errors};rhi_t*r=NULL,*other=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r&&rhi_init(&d,&other)==RHI_OK&&other);
    rhi_resident_limits_t limits={0};CHECK(rhi_resident_limits(r,&limits)==RHI_OK&&limits.max_bindings>=2&&limits.max_dispatches_per_frame==64);
    CHECK(rhi_is_bindless(r));rhi_pipeline_t refused=99;CHECK(rhi_create_resident_pipeline(r,wrong,wrongn,&refused)==RHI_ERROR_UNSUPPORTED&&!refused);
    rhi_pipeline_t first=0,second=0,foreign=0;CHECK(rhi_create_resident_pipeline(r,a,an,&first)==RHI_OK&&rhi_create_resident_pipeline(r,b,bn,&second)==RHI_OK&&rhi_create_resident_pipeline(other,a,an,&foreign)==RHI_OK&&first!=foreign);
    CHECK(!malformed(r,a,an));
    uint32_t data[35*12]={0};for(uint32_t i=0;i<35;++i){float c[4]={.5f+(i%2)*.25f,.25f+(i%3)*.125f,.75f,.5f};memcpy(data+12*i+4,c,sizeof c);data[12*i+8]=1;}
    rhi_storage_desc_t sd={sizeof data,data,RHI_STORAGE_READ};rhi_buffer_t seed=0,moved=0,final=0,other_seed=0,short_buf=0,legacy=0;
    CHECK(rhi_create_resident_storage(r,&sd,&seed)==RHI_OK&&rhi_create_resident_storage(other,&sd,&other_seed)==RHI_OK&&seed!=other_seed);
    sd.data=NULL;sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;CHECK(rhi_create_resident_storage(r,&sd,&moved)==RHI_OK&&rhi_create_resident_storage(r,&sd,&final)==RHI_OK);sd.size=4;CHECK(rhi_create_resident_storage(r,&sd,&short_buf)==RHI_OK);
    rhi_buffer_desc_t ordinary={sizeof data,data};CHECK(rhi_create_buffer(r,&ordinary,&legacy)==RHI_OK);
    CHECK(g[0]==0x31584448u&&g[3]==4&&g[4]==1&&g[8]==0&&g[9]==0&&g[10]==0);size_t header=44,vs=g[5],ps=g[6];CHECK(vs>=4&&vs<=gn-header&&ps>=4&&ps==gn-header-vs);
    rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};rhi_pipeline_desc_t shader={0};shader.push_size=4;shader.auto_bind=&binding;shader.auto_bind_count=1;shader.vertex.backend_data=(const uint8_t*)g+header;shader.vertex.backend_data_size=vs;shader.fragment.backend_data=(const uint8_t*)g+header+vs;shader.fragment.backend_data_size=ps;
    rhi_target_desc_t td={7,5,0,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t target=0;rhi_texture_t tex=0;CHECK(rhi_create_target(r,&td,&target,&tex)==RHI_OK);rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t draw=0;CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&draw)==RHI_OK);
    rhi_buffer_t ab[]={seed,moved},bc[]={moved,final};CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_INVALID_STATE);
    for(unsigned frame=0;frame<5;++frame){CHECK(rhi_begin_frame(r)==RHI_OK);if(frame==4){float alpha=.75f;for(unsigned i=0;i<35;++i)CHECK(rhi_update_buffer(r,seed,12*i*4+7*4,&alpha,4)==RHI_OK);}
        CHECK(!hue_test_resident_snapshot(r,0));CHECK(rhi_dispatch_resident(r,foreign,ab,2,5)==RHI_ERROR_INVALID_HANDLE);
        rhi_buffer_t bad[]={other_seed,moved};CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_HANDLE);bad[0]=legacy;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_HANDLE);bad[0]=seed;bad[1]=seed;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);bad[0]=moved;bad[1]=moved;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);bad[0]=seed;bad[1]=short_buf;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_dispatch_resident(r,first,ab,2,4)==RHI_ERROR_INVALID_ARGUMENT&&rhi_dispatch_resident(r,first,ab,1,5)==RHI_ERROR_INVALID_ARGUMENT);
        if(frame==0||frame==2){for(unsigned i=0;i<62;++i)CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_OK);}
        CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_OK&&rhi_dispatch_resident(r,second,bc,2,5)==RHI_OK&&!hue_test_resident_snapshot(r,1));
        if(frame==0||frame==2)CHECK(hue_test_resident_cursor(r)==64&&rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_LIMIT&&!hue_test_resident_snapshot(r,1));
        if(frame==4){float alpha=.875f;for(unsigned i=0;i<35;++i)CHECK(rhi_update_buffer(r,final,12*i*4+7*4,&alpha,4)==RHI_OK);}
        const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,target,clear)==RHI_OK);CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_INVALID_STATE&&hue_test_resident_pass_guard(r,first,ab,2,5)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,draw)==RHI_OK&&rhi_push_constants(r,&final,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    }
    /* Destroy referenced intermediates/pipeline before the final readback;
     * pending GPU references must retain ownership until the fence completes. */
    CHECK(rhi_destroy_resident_pipeline(r,first)==RHI_OK&&rhi_destroy_buffer(r,moved)==RHI_OK);
    CHECK(rhi_destroy_resident_pipeline(r,first)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_buffer(r,moved)==RHI_ERROR_INVALID_HANDLE);
    uint8_t pixels[5*32];memset(pixels,0xa5,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y){for(unsigned x=0;x<7;++x){unsigned i=y*7+x;unsigned expected[]={srgb((.5f+(i%2)*.25f)*.5f),srgb(.25f+(i%3)*.125f),srgb(.75f*.25f),223};for(unsigned c=0;c<4;++c)CHECK(abs((int)pixels[32*y+4*x+c]-(int)expected[c])<=1);}for(unsigned x=28;x<32;++x)CHECK(pixels[32*y+x]==0xa5);}
    /* A completed fence lets the same slot safely reissue a different ID.
     * The new null-data storage is GPU-zeroed; prove zero through compute and raster. */
    CHECK(!hue_test_resident_collect(r));rhi_buffer_t zero=0,reused=0;sd.size=sizeof data;sd.access=RHI_STORAGE_READ;CHECK(rhi_create_resident_storage(r,&sd,&zero)==RHI_OK);
    CHECK((zero&RHI_HANDLE_SLOT_MASK)==(moved&RHI_HANDLE_SLOT_MASK)&&zero!=moved);
    sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;CHECK(rhi_create_resident_storage(r,&sd,&reused)==RHI_OK);
    rhi_pipeline_t again=0;CHECK(rhi_create_resident_pipeline(r,a,an,&again)==RHI_OK&&again!=first&&(again&RHI_HANDLE_SLOT_MASK)==(first&RHI_HANDLE_SLOT_MASK));
    rhi_buffer_t az[]={zero,reused},bz[]={reused,final};CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(!hue_test_resident_snapshot(r,0));CHECK(rhi_dispatch_resident(r,first,az,2,5)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_dispatch_resident(r,again,ab,2,5)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_dispatch_resident(r,again,az,2,5)==RHI_OK&&rhi_dispatch_resident(r,second,bz,2,5)==RHI_OK&&!hue_test_resident_snapshot(r,1));
    const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,draw)==RHI_OK&&rhi_push_constants(r,&final,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    memset(pixels,0xa5,sizeof pixels);CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y)for(unsigned x=0;x<7;++x){unsigned i=32*y+4*x;CHECK(pixels[i]==0&&pixels[i+1]==255&&pixels[i+2]==0&&pixels[i+3]==255);}
    CHECK(rhi_destroy_resident_pipeline(r,again)==RHI_OK&&rhi_destroy_buffer(r,zero)==RHI_OK&&rhi_destroy_buffer(r,reused)==RHI_OK);
    CHECK(!hue_test_resident_collect(r));rhi_buffer_t ordinary_reuse=0;CHECK(rhi_create_buffer(r,&ordinary,&ordinary_reuse)==RHI_OK);
    CHECK((ordinary_reuse&RHI_HANDLE_SLOT_MASK)==(moved&RHI_HANDLE_SLOT_MASK)&&!hue_test_resident_slot_restore(r,ordinary_reuse)&&rhi_destroy_buffer(r,ordinary_reuse)==RHI_OK);
    puts("PASS cap 64/65, frame-ring reuse, stale generation, actual GPU zero initialization");
    CHECK(rhi_destroy_resident_pipeline(r,second)==RHI_OK&&rhi_destroy_buffer(r,seed)==RHI_OK&&rhi_destroy_buffer(r,final)==RHI_OK&&rhi_destroy_buffer(r,short_buf)==RHI_OK&&rhi_destroy_buffer(r,legacy)==RHI_OK&&rhi_destroy_pipeline(r,draw)==RHI_OK&&rhi_destroy_target(r,target)==RHI_OK);
    rhi_shutdown(other);rhi_shutdown(r);CHECK(!errors);puts("PASS D3D12 resident two compute stages -> raster: 35 GPU-only pixels, five frames, same heap and command stream");return 0;
}
int main(int argc,char**argv){size_t an,bn,gn,wn;CHECK(argc==5);uint32_t*a=load(argv[1],&an),*b=load(argv[2],&bn),*g=load(argv[3],&gn),*w=load(argv[4],&wn);CHECK(a&&b&&g&&w);CHECK(!exercise(a,an,b,bn,g,gn,w,wn)&&!hue_test_resident_creation_failure());free(a);free(b);free(g);free(w);return 0;}
