/* Actual sealed D3D12 compaction -> indexed indirect raster. The
 * test-only provider observer records real void command calls/arguments. */
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "rhi_targets.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
extern int hue_test_compact_snapshot(rhi_t*,int);
extern unsigned hue_test_compact_indirect_count(void);
extern unsigned hue_test_compact_ordinary_count(void);
extern int hue_test_compact_exact_indirect(rhi_t*,rhi_pipeline_t);
extern int hue_test_compact_collect(rhi_t*);
extern int hue_test_compact_terminal(void);
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
#define CAP 65536u
#define FRAMES 6u
static uint32_t flags[CAP];
static uint8_t pixels[CAP*4u];
static uint32_t*load(const char*name,size_t*n){FILE*f=fopen(name,"rb");if(!f)return NULL;if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);if(l<20||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}fclose(f);*n=(size_t)l;return p;}
static void log_message(void*u,const char*m){unsigned*err=u;if(strstr(m,"D3D12 validation ERROR"))++*err;fprintf(stderr,"%s\n",m);}
static uint32_t flag(unsigned frame,uint32_t i){
    switch(frame){case 0:return 7;case 1:return 1;case 2:return (i==0||i==255||i==256)?2:0;
    case 3:return (i%2u)?0:UINT32_MAX;case 4:return 0;default:return (i%13u==3u||i==65535u)?9:0;}
}
static uint32_t count_for(unsigned frame){return frame==1?0:frame==2?257:CAP;}
static int check_pixels(rhi_t*r,rhi_target_t target,unsigned frame){
    rhi_target_readback_desc_t rb={pixels,sizeof pixels,256u*4u};memset(pixels,0x55,sizeof pixels);
    CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    uint32_t rank=0;
    for(uint32_t i=0;i<count_for(frame);++i)if(flag(frame,i)){
        uint8_t *p=pixels+4u*rank++;
        CHECK(p[0]==(uint8_t)i&&p[1]==(uint8_t)(i>>8)&&p[2]==255&&p[3]==255);
    }
    for(uint32_t i=rank;i<CAP;++i){uint8_t *p=pixels+4u*i;CHECK(!p[0]&&!p[1]&&!p[2]&&!p[3]);}
    printf("frame %u n=%u visible=%u exact RGBA8_SRGB stable rank pixels\n",frame,count_for(frame),rank);
    return 0;
}
static int exercise(const uint32_t*map,size_t mapn,const uint32_t*g,size_t gn){
    rhi_device_desc_t forced={.backend=rhi_d3d12_backend(),.force_bindful_fallback=1};rhi_t*denied=NULL;
    CHECK(rhi_init(&forced,&denied)==RHI_ERROR_UNSUPPORTED&&!denied);
    unsigned errors=0;rhi_device_desc_t d={.backend=rhi_d3d12_backend(),.enable_validation=1,.log=log_message,.log_user=&errors};
    rhi_t*r=NULL,*other=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&rhi_init(&d,&other)==RHI_OK);
    rhi_compaction_limits_t limit;
    CHECK(rhi_compaction_limits(r,&limit)==RHI_OK&&limit.max_candidates==CAP&&limit.max_plans==8);
    CHECK(rhi_is_bindless(r)&&r->backend->abi_version==11);
    const uint32_t mesh[]={999,999,999,1,2,3,3,2,4};
    rhi_buffer_t indices=0,foreign_indices=0;
    const rhi_buffer_desc_t bd={sizeof mesh,mesh};CHECK(rhi_create_buffer(r,&bd,&indices)==RHI_OK&&rhi_create_buffer(other,&bd,&foreign_indices)==RHI_OK);
    rhi_pipeline_t plan=0,plan2=0,foreign_plan=0,unused=99;
    CHECK(rhi_prepare_compacted_draw(r,indices,6,4,-1,CAP,&unused)==RHI_ERROR_INVALID_ARGUMENT&&!unused);
    CHECK(rhi_prepare_compacted_draw(r,indices,6,3,-1,CAP,&plan)==RHI_OK&&rhi_prepare_compacted_draw(r,indices,6,3,-1,CAP,&plan2)==RHI_OK);
    CHECK(rhi_prepare_compacted_draw(other,foreign_indices,6,3,-1,CAP,&foreign_plan)==RHI_OK&&foreign_plan!=plan);
    rhi_buffer_t source=0,mask=0,ids=0,short_ids=0,foreign=0;
    rhi_storage_desc_t sd={CAP*4u,NULL,RHI_STORAGE_READ};
    CHECK(rhi_create_resident_storage(r,&sd,&source)==RHI_OK&&rhi_create_resident_storage(other,&sd,&foreign)==RHI_OK);
    sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;
    CHECK(rhi_create_resident_storage(r,&sd,&mask)==RHI_OK&&rhi_create_resident_storage(r,&sd,&ids)==RHI_OK);
    sd.size=4;CHECK(rhi_create_resident_storage(r,&sd,&short_ids)==RHI_OK);
    rhi_pipeline_t fill=0;CHECK(rhi_create_resident_pipeline(r,map,mapn,&fill)==RHI_OK);
    CHECK(g[0]==0x31584448u&&g[3]==4&&g[4]==1&&g[8]==0&&g[9]==0&&g[10]==0);
    size_t header=44,vs=g[5],ps=g[6];CHECK(vs>=4&&vs<=gn-header&&ps>=4&&ps==gn-header-vs);
    rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};rhi_pipeline_desc_t shader={0};
    shader.push_size=4;shader.auto_bind=&binding;shader.auto_bind_count=1;
    shader.vertex.backend_data=(const uint8_t*)g+header;shader.vertex.backend_data_size=vs;
    shader.fragment.backend_data=(const uint8_t*)g+header+vs;shader.fragment.backend_data_size=ps;
    rhi_target_desc_t td={256,256,0,RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t targets[FRAMES]={0};rhi_texture_t texture=0;
    for(unsigned i=0;i<FRAMES;++i)CHECK(rhi_create_target(r,&td,&targets[i],&texture)==RHI_OK);
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t raster=0;CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&raster)==RHI_OK);
    const float clear[]={0,0,0,0};rhi_buffer_t pair[]={source,mask};uint32_t marker=23;
    /* All successful writers must invalidate the exact output token. */
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_compact_indices(r,plan,mask,ids,0)==RHI_OK);
    CHECK(rhi_update_buffer(r,ids,0,&marker,4)==RHI_OK);
    CHECK(rhi_begin_target(r,targets[0],clear)==RHI_OK&&rhi_set_pipeline(r,raster)==RHI_OK&&rhi_push_constants(r,&ids,4)==RHI_OK);
    CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_STATE&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_compact_indices(r,plan,mask,ids,0)==RHI_OK);
    pair[1]=ids;CHECK(rhi_dispatch_resident(r,fill,pair,2,256)==RHI_OK);pair[1]=mask;
    CHECK(rhi_begin_target(r,targets[0],clear)==RHI_OK&&rhi_set_pipeline(r,raster)==RHI_OK&&rhi_push_constants(r,&ids,4)==RHI_OK);
    CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_STATE&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_compact_indices(r,plan,mask,ids,0)==RHI_OK&&rhi_compact_indices(r,plan2,mask,ids,0)==RHI_OK);
    CHECK(rhi_begin_target(r,targets[0],clear)==RHI_OK&&rhi_set_pipeline(r,raster)==RHI_OK&&rhi_push_constants(r,&ids,4)==RHI_OK);
    CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_STATE&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    unsigned indirect_before=hue_test_compact_indirect_count(),ordinary_before=hue_test_compact_ordinary_count();
    for(unsigned f=0;f<FRAMES;++f){
        for(uint32_t i=0;i<CAP;++i)flags[i]=flag(f,i);
        CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_update_buffer(r,source,0,flags,sizeof flags)==RHI_OK);
        CHECK(rhi_dispatch_resident(r,fill,pair,2,256)==RHI_OK);
        CHECK(!hue_test_compact_snapshot(r,-1));
        CHECK(rhi_compact_indices(r,foreign_plan,mask,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,fill,mask,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,foreign,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,mask,foreign,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,mask,source,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,mask,short_ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,ids,ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,indices,ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,mask,ids,CAP+1u)==RHI_ERROR_LIMIT);
        CHECK(!hue_test_compact_snapshot(r,0));
        CHECK(rhi_compact_indices(r,plan,mask,ids,count_for(f))==RHI_OK);
        CHECK(!hue_test_compact_snapshot(r,count_for(f)?3:1));
        CHECK(rhi_compact_indices(r,plan,mask,ids,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_update_buffer(r,ids,CAP*4u,&marker,4)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_begin_target(r,targets[f],clear)==RHI_OK&&rhi_set_pipeline(r,raster)==RHI_OK);
        CHECK(rhi_compact_indices(r,plan2,mask,ids,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_push_constants(r,&mask,4)==RHI_OK&&rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_push_constants(r,&ids,4)==RHI_OK&&rhi_draw_indexed_compacted(r,plan,4)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_draw_indexed_compacted(r,plan2,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_OK&&!hue_test_compact_exact_indirect(r,plan)&&rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_STATE);
        /* Ordinary indexed draw immediately after indirect reuses the same bound shader and first visible rank. */
        if(f==0)CHECK(rhi_draw_indexed(r,indices,6,3,-1,1,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    }
    CHECK(hue_test_compact_indirect_count()==indirect_before+FRAMES&&hue_test_compact_ordinary_count()==ordinary_before+1u);
    CHECK(rhi_destroy_compacted_draw(r,plan)==RHI_OK&&rhi_destroy_compacted_draw(r,plan)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,indices)==RHI_OK&&rhi_destroy_buffer(r,ids)==RHI_OK&&rhi_destroy_buffer(r,mask)==RHI_OK);
    for(unsigned f=0;f<FRAMES;++f)CHECK(!check_pixels(r,targets[f],f));
    CHECK(rhi_destroy_compacted_draw(r,plan2)==RHI_OK&&rhi_destroy_resident_pipeline(r,fill)==RHI_OK);
    CHECK(!hue_test_compact_collect(r)&&rhi_destroy_pipeline(r,raster)==RHI_OK);
    /* Frame slots have actually completed. Reuse a plan slot without ever
     * reissuing the old numeric plan; prove stale rejection on recorded work. */
    rhi_buffer_t mesh_again=0;CHECK(rhi_create_buffer(r,&bd,&mesh_again)==RHI_OK);
    rhi_pipeline_t again=0;CHECK(rhi_prepare_compacted_draw(r,mesh_again,6,3,-1,1,&again)==RHI_OK);
    CHECK(again!=plan&&(again&RHI_HANDLE_SLOT_MASK)==(plan&RHI_HANDLE_SLOT_MASK));
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_compact_indices(r,plan,source,short_ids,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_compact_indices(r,again,source,short_ids,0)==RHI_OK);
    CHECK(rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_compacted_draw(r,again)==RHI_OK&&rhi_destroy_compacted_draw(r,again)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,source)==RHI_OK&&rhi_destroy_buffer(r,short_ids)==RHI_OK);
    for(unsigned f=0;f<FRAMES;++f)CHECK(rhi_destroy_target(r,targets[f])==RHI_OK);
    CHECK(rhi_destroy_buffer(r,mesh_again)==RHI_OK);
    rhi_shutdown(other);rhi_shutdown(r);CHECK(!errors);
    puts("PASS D3D12 sealed indexed compaction: six reused frames, 1 ExecuteIndirect command each, same heap/frame, no host wait/submit in compact");
    return 0;
}
int main(int argc,char**argv){size_t mn,gn;CHECK(argc==3);uint32_t*m=load(argv[1],&mn),*g=load(argv[2],&gn);CHECK(m&&g);CHECK(!exercise(m,mn,g,gn)&&!hue_test_compact_terminal());free(m);free(g);return 0;}
