/* Actual sealed compaction -> one indexed indirect raster, no host roundtrip
 * inside compaction. CPU reads only final targets as an independent oracle. */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned host_ops,dispatches,indirect_draws,ordinary_draws,fail_stage,fail_idle;
static VkFence hold_retirement;
static VkResult VKAPI_CALL spy_wait(VkDevice d,uint32_t n,const VkFence*f,VkBool32 a,uint64_t t){++host_ops;return vkWaitForFences(d,n,f,a,t);}
static VkResult VKAPI_CALL spy_idle(VkDevice d){++host_ops;if(fail_idle)return VK_ERROR_UNKNOWN;return vkDeviceWaitIdle(d);}
static VkResult VKAPI_CALL spy_submit(VkQueue q,uint32_t n,const VkSubmitInfo2*s,VkFence f){++host_ops;return vkQueueSubmit2(q,n,s,f);}
static VkResult VKAPI_CALL spy_map(VkDevice d,VkDeviceMemory m,VkDeviceSize o,VkDeviceSize n,VkMemoryMapFlags f,void**p){++host_ops;return vkMapMemory(d,m,o,n,f,p);}
static VkResult VKAPI_CALL spy_alloc(VkDevice d,const VkMemoryAllocateInfo*i,const VkAllocationCallbacks*c,VkDeviceMemory*m){++host_ops;return vkAllocateMemory(d,i,c,m);}
static VkResult VKAPI_CALL spy_sets(VkDevice d,const VkDescriptorSetAllocateInfo*i,VkDescriptorSet*s){++host_ops;return vkAllocateDescriptorSets(d,i,s);}
static VkResult VKAPI_CALL spy_pipeline(VkDevice d,VkPipelineCache cache,uint32_t n,const VkComputePipelineCreateInfo*i,const VkAllocationCallbacks*a,VkPipeline*p){++host_ops;if(fail_stage&&!--fail_stage)return VK_ERROR_OUT_OF_HOST_MEMORY;return vkCreateComputePipelines(d,cache,n,i,a,p);}
static void VKAPI_CALL spy_dispatch(VkCommandBuffer c,uint32_t x,uint32_t y,uint32_t z){++dispatches;vkCmdDispatch(c,x,y,z);}
static void VKAPI_CALL spy_indirect(VkCommandBuffer c,VkBuffer b,VkDeviceSize o,uint32_t n,uint32_t stride){indirect_draws+=n;vkCmdDrawIndexedIndirect(c,b,o,n,stride);}
static void VKAPI_CALL spy_indexed(VkCommandBuffer c,uint32_t n,uint32_t i,uint32_t f,int32_t b,uint32_t a){++ordinary_draws;vkCmdDrawIndexed(c,n,i,f,b,a);}
static VkResult VKAPI_CALL spy_fence(VkDevice d,VkFence f){if(hold_retirement&&f==hold_retirement)return VK_NOT_READY;return vkGetFenceStatus(d,f);}
#define vkGetFenceStatus spy_fence
#define vkWaitForFences spy_wait
#define vkDeviceWaitIdle spy_idle
#define vkQueueSubmit2 spy_submit
#define vkMapMemory spy_map
#define vkAllocateMemory spy_alloc
#define vkAllocateDescriptorSets spy_sets
#define vkCreateComputePipelines spy_pipeline
#define vkCmdDispatch spy_dispatch
#define vkCmdDrawIndexedIndirect spy_indirect
#define vkCmdDrawIndexed spy_indexed
#include "rhi_vulkan.c"
#undef vkGetFenceStatus
#undef vkWaitForFences
#undef vkDeviceWaitIdle
#undef vkQueueSubmit2
#undef vkMapMemory
#undef vkAllocateMemory
#undef vkAllocateDescriptorSets
#undef vkCreateComputePipelines
#undef vkCmdDispatch
#undef vkCmdDrawIndexedIndirect
#undef vkCmdDrawIndexed
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
#define CAP 65536u
#define FRAMES 6u
static uint32_t flags[CAP];
static uint8_t pixels[CAP*4u];
static uint32_t*load(const char*name,size_t*n){FILE*f=fopen(name,"rb");if(!f)return NULL;if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);if(l<20||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}fclose(f);*n=(size_t)l;return p;}
static void log_message(void*u,const char*m){unsigned*err=u;if(strstr(m,"Vulkan validation error"))++*err;fprintf(stderr,"%s\n",m);}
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
static int exercise(const uint32_t*map,size_t mapn,const uint32_t*g,size_t gn,unsigned force){
    unsigned errors=0;rhi_device_desc_t d={.backend=rhi_vulkan_backend(),.force_bindful_fallback=force,.enable_validation=1,.log=log_message,.log_user=&errors};
    rhi_t*r=NULL,*other=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&rhi_init(&d,&other)==RHI_OK);
    rv_t*v=r->state;rhi_compaction_limits_t limit;
    CHECK(rhi_compaction_limits(r,&limit)==RHI_OK&&limit.max_candidates==CAP&&limit.max_plans==RV_COMPACT_PLANS);
    CHECK(v->headless&&(!force||!v->bindless)&&r->backend->abi_version==11);
    const uint32_t mesh[]={999,999,999,1,2,3,3,2,4};
    rhi_buffer_t indices=0,foreign_indices=0;
    const rhi_buffer_desc_t bd={sizeof mesh,mesh};CHECK(rhi_create_buffer(r,&bd,&indices)==RHI_OK&&rhi_create_buffer(other,&bd,&foreign_indices)==RHI_OK);
    rhi_pipeline_t plan=0,plan2=0,foreign_plan=0,unused=99;
    CHECK(rhi_prepare_compacted_draw(r,indices,6,4,-1,CAP,&unused)==RHI_ERROR_INVALID_ARGUMENT&&!unused);
    fail_stage=2;CHECK(rhi_prepare_compacted_draw(r,indices,6,3,-1,CAP,&unused)==RHI_ERROR_OUT_OF_MEMORY&&!unused);
    for(uint32_t i=0;i<RV_COMPACT_PLANS;++i)CHECK(!v->compact[i].generation&&!v->compact[i].frames[0].args.buffer&&!v->compact[i].stages[0].pipeline);
    CHECK(rhi_prepare_compacted_draw(r,indices,6,3,-1,CAP,&plan)==RHI_OK&&rhi_prepare_compacted_draw(r,indices,6,3,-1,CAP,&plan2)==RHI_OK);
    CHECK(rhi_prepare_compacted_draw(other,foreign_indices,6,3,-1,CAP,&foreign_plan)==RHI_OK&&foreign_plan!=plan);
    rhi_buffer_t source=0,mask=0,ids=0,short_ids=0,foreign=0;
    rhi_storage_desc_t sd={CAP*4u,NULL,RHI_STORAGE_READ};
    CHECK(rhi_create_resident_storage(r,&sd,&source)==RHI_OK&&rhi_create_resident_storage(other,&sd,&foreign)==RHI_OK);
    sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;
    CHECK(rhi_create_resident_storage(r,&sd,&mask)==RHI_OK&&rhi_create_resident_storage(r,&sd,&ids)==RHI_OK);
    sd.size=4;CHECK(rhi_create_resident_storage(r,&sd,&short_ids)==RHI_OK);
    rhi_pipeline_t fill=0;CHECK(rhi_create_resident_pipeline(r,map,mapn,&fill)==RHI_OK);
    CHECK(g[0]==0x31505348u&&g[3]==4&&g[4]==1&&g[12]==0&&g[13]==0&&g[14]==0);
    size_t cursor=15,sizes[4];const uint32_t*stages[4];
    for(unsigned i=0;i<4;++i){size_t n=g[6+i];CHECK(n>=5&&n<=(gn/4-cursor));stages[i]=g+cursor;sizes[i]=n*4;cursor+=n;}CHECK(cursor==gn/4);
    rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};rhi_pipeline_desc_t shader={0};
    shader.push_size=4;shader.auto_bind=&binding;shader.auto_bind_count=1;
    shader.vertex.bindless_spirv=stages[0];shader.vertex.bindless_size=sizes[0];shader.fragment.bindless_spirv=stages[1];shader.fragment.bindless_size=sizes[1];
    shader.vertex.fallback_spirv=stages[2];shader.vertex.fallback_size=sizes[2];shader.fragment.fallback_spirv=stages[3];shader.fragment.fallback_size=sizes[3];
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
    unsigned indirect_before=indirect_draws,ordinary_before=ordinary_draws;
    for(unsigned f=0;f<FRAMES;++f){
        for(uint32_t i=0;i<CAP;++i)flags[i]=flag(f,i);
        CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_update_buffer(r,source,0,flags,sizeof flags)==RHI_OK);
        CHECK(rhi_dispatch_resident(r,fill,pair,2,256)==RHI_OK);
        unsigned old=host_ops,ds=dispatches;
        CHECK(rhi_compact_indices(r,foreign_plan,mask,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,fill,mask,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,foreign,ids,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,mask,foreign,0)==RHI_ERROR_INVALID_HANDLE);
        CHECK(rhi_compact_indices(r,plan,mask,source,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,mask,short_ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,ids,ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,indices,ids,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_compact_indices(r,plan,mask,ids,CAP+1u)==RHI_ERROR_LIMIT);
        CHECK(host_ops==old&&dispatches==ds);
        CHECK(rhi_compact_indices(r,plan,mask,ids,count_for(f))==RHI_OK);
        CHECK(host_ops==old&&dispatches==ds+(count_for(f)?3u:1u));
        CHECK(rhi_compact_indices(r,plan,mask,ids,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_update_buffer(r,ids,CAP*4u,&marker,4)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_begin_target(r,targets[f],clear)==RHI_OK&&rhi_set_pipeline(r,raster)==RHI_OK);
        CHECK(rhi_compact_indices(r,plan2,mask,ids,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_push_constants(r,&mask,4)==RHI_OK&&rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_push_constants(r,&ids,4)==RHI_OK&&rhi_draw_indexed_compacted(r,plan,4)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_draw_indexed_compacted(r,plan2,0)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_OK&&rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_STATE);
        /* Ordinary indexed draw immediately after indirect reuses the same bound shader and first visible rank. */
        if(f==0)CHECK(rhi_draw_indexed(r,indices,6,3,-1,1,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    }
    CHECK(indirect_draws==indirect_before+FRAMES&&ordinary_draws==ordinary_before+1u);
    CHECK(rhi_destroy_compacted_draw(r,plan)==RHI_OK&&rhi_destroy_compacted_draw(r,plan)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,indices)==RHI_OK&&rhi_destroy_buffer(r,ids)==RHI_OK&&rhi_destroy_buffer(r,mask)==RHI_OK);
    for(unsigned f=0;f<FRAMES;++f)CHECK(!check_pixels(r,targets[f],f));
    CHECK(rhi_destroy_compacted_draw(r,plan2)==RHI_OK&&rhi_destroy_resident_pipeline(r,fill)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,raster)==RHI_OK);
    /* Frame slots have actually completed. Reuse a plan slot without ever
     * reissuing the old numeric plan; prove stale rejection on recorded work. */
    rhi_buffer_t mesh_again=0;CHECK(rhi_create_buffer(r,&bd,&mesh_again)==RHI_OK);
    rhi_pipeline_t again=0;CHECK(rhi_prepare_compacted_draw(r,mesh_again,6,3,-1,1,&again)==RHI_OK);
    CHECK(again!=plan&&(again&RHI_HANDLE_SLOT_MASK)==(plan&RHI_HANDLE_SLOT_MASK));
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_compact_indices(r,plan,source,short_ids,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_compact_indices(r,again,source,short_ids,0)==RHI_OK);
    rv_compact_plan_t *live=rv_find_compact(v,again);CHECK(live);
    uint32_t flight=v->frame_index;VkBuffer args=live->frames[flight].args.buffer;
    CHECK(rhi_end_frame(r)==RHI_OK);
    /* Conservatively hold the actual submitted frame's retirement status.
     * No fake successful completion is ever reported. The native objects
     * must survive logical destroy and unknown shutdown completion. */
    hold_retirement=v->frames[flight].fence;
    CHECK(rhi_destroy_compacted_draw(r,again)==RHI_OK&&live->retire_mask&&live->frames[flight].args.buffer==args);
    CHECK(rhi_destroy_compacted_draw(r,again)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,source)==RHI_OK&&rhi_destroy_buffer(r,short_ids)==RHI_OK);
    for(unsigned f=0;f<FRAMES;++f)CHECK(rhi_destroy_target(r,targets[f])==RHI_OK);
    CHECK(rhi_destroy_buffer(r,mesh_again)==RHI_OK);
    rhi_shutdown(other);
    rv_t *prior=atomic_load_explicit(&rv_quarantine_list,memory_order_acquire);
    fail_idle=1;rhi_shutdown(r);fail_idle=0;
    CHECK(atomic_load_explicit(&rv_quarantine_list,memory_order_acquire)==v&&v->quarantine_next==prior);
    CHECK(v->failed&&!v->log&&!v->log_user&&live->retire_mask&&live->frames[flight].args.buffer==args);
    hold_retirement=VK_NULL_HANDLE;
    /* Test only: the real idle wait must complete before native destruction. */
    atomic_store_explicit(&rv_quarantine_list,prior,memory_order_release);
    rv_shutdown(v);CHECK(!errors);
    printf("PASS sealed indexed compaction: six reused frames, 1 indirect command each, no host allocation/map/wait/submit in compact; force=%u\n",force);
    return 0;
}
int main(int argc,char**argv){size_t mn,gn;CHECK(argc==3);uint32_t*m=load(argv[1],&mn),*g=load(argv[2],&gn);CHECK(m&&g);CHECK(!exercise(m,mn,g,gn,0)&&!exercise(m,mn,g,gn,1));free(m);free(g);return 0;}
