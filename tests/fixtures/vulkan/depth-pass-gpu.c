/* Actual R8 color attachment and GPU texture reads, not a CPU conversion. */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned images,depth_images,draws,host_ops,format_queries,format_fault,depth_psos;
static unsigned expected_color,expected_depth,expected_depth_pso;
static uint32_t spying_pass,spying_load;
static VkImageView expected_depth_view;
static VkImage expected_color_image,expected_depth_image;
static unsigned depth_load_barriers,color_load_barriers,depth_only_color_barriers;
static VkResult VKAPI_CALL spy_image(VkDevice d,const VkImageCreateInfo*i,const VkAllocationCallbacks*a,VkImage*out){
    ++images;if(i->usage&VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT)++depth_images;
    return vkCreateImage(d,i,a,out);
}
static void VKAPI_CALL spy_format(VkPhysicalDevice d,VkFormat f,VkFormatProperties*p){
    ++format_queries;vkGetPhysicalDeviceFormatProperties(d,f,p);
    if(f==VK_FORMAT_D32_SFLOAT&&format_fault==1)p->optimalTilingFeatures&=~VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
}
static VkResult VKAPI_CALL spy_limits(VkPhysicalDevice d,VkFormat f,VkImageType t,VkImageTiling ti,VkImageUsageFlags u,VkImageCreateFlags c,VkImageFormatProperties*p){
    ++format_queries;if(f==VK_FORMAT_D32_SFLOAT&&format_fault==2&&(u&VK_IMAGE_USAGE_SAMPLED_BIT))return VK_ERROR_FORMAT_NOT_SUPPORTED;
    return vkGetPhysicalDeviceImageFormatProperties(d,f,t,ti,u,c,p);
}
static void VKAPI_CALL spy_begin(VkCommandBuffer c,const VkRenderingInfo*i){
    if(spying_pass){
        if(i->colorAttachmentCount!=(expected_color?1u:0u)||!!i->pColorAttachments!=!!expected_color||
           !!i->pDepthAttachment!=!!expected_depth||i->pStencilAttachment)abort();
        if(expected_color&&(i->pColorAttachments->loadOp!=(expected_color==2?VK_ATTACHMENT_LOAD_OP_LOAD:VK_ATTACHMENT_LOAD_OP_CLEAR)||
           i->pColorAttachments->storeOp!=VK_ATTACHMENT_STORE_OP_STORE))abort();
        if(expected_depth&&(i->pDepthAttachment->imageView!=expected_depth_view||
           i->pDepthAttachment->loadOp!=(expected_depth==2?VK_ATTACHMENT_LOAD_OP_LOAD:VK_ATTACHMENT_LOAD_OP_CLEAR)||
           i->pDepthAttachment->storeOp!=VK_ATTACHMENT_STORE_OP_STORE||
           (expected_depth==1&&i->pDepthAttachment->clearValue.depthStencil.depth!=0.75f)))abort();
    }
    vkCmdBeginRendering(c,i);
}
static void VKAPI_CALL spy_barrier(VkCommandBuffer c,const VkDependencyInfo*i){
    if(spying_pass)for(unsigned j=0;j<i->imageMemoryBarrierCount;++j){
        const VkImageMemoryBarrier2*b=i->pImageMemoryBarriers+j;
        if(!expected_color&&b->image==expected_color_image)++depth_only_color_barriers;
        if(spying_load&&b->oldLayout==VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL&&
           b->image==expected_depth_image&&b->newLayout==VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL){
            if(!(b->srcStageMask&VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT)||
               !(b->srcStageMask&VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT)||
               !(b->srcAccessMask&VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT)||
               !(b->dstAccessMask&VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT))abort();
            ++depth_load_barriers;
        }
        if(spying_load&&expected_color==2&&b->newLayout==VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL){
            if(!(b->srcStageMask&VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT)||
               !(b->srcAccessMask&VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT)||
               !(b->dstAccessMask&VK_ACCESS_2_COLOR_ATTACHMENT_READ_BIT))abort();
            ++color_load_barriers;
        }
    }
    vkCmdPipelineBarrier2(c,i);
}
static VkResult VKAPI_CALL spy_pso(VkDevice d,VkPipelineCache cache,uint32_t n,const VkGraphicsPipelineCreateInfo*i,const VkAllocationCallbacks*a,VkPipeline*out){
    if(expected_depth_pso){
        const VkPipelineRenderingCreateInfo*render=i->pNext;
        if(n!=1||!render||render->sType!=VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO||
           render->colorAttachmentCount||render->pColorAttachmentFormats||render->depthAttachmentFormat!=VK_FORMAT_D32_SFLOAT||
           !i->pColorBlendState||i->pColorBlendState->attachmentCount||i->pColorBlendState->pAttachments||i->stageCount!=2||
           i->pStages[1].stage!=VK_SHADER_STAGE_FRAGMENT_BIT||!i->pStages[1].module)abort();
        ++depth_psos;
    }
    return vkCreateGraphicsPipelines(d,cache,n,i,a,out);
}
static void VKAPI_CALL spy_draw(VkCommandBuffer c,uint32_t n,uint32_t m,uint32_t f,uint32_t a){++draws;vkCmdDraw(c,n,m,f,a);}
static VkResult VKAPI_CALL spy_wait(VkDevice d,uint32_t n,const VkFence*f,VkBool32 a,uint64_t t){++host_ops;return vkWaitForFences(d,n,f,a,t);}
static VkResult VKAPI_CALL spy_idle(VkDevice d){++host_ops;return vkDeviceWaitIdle(d);}
static VkResult VKAPI_CALL spy_submit(VkQueue q,uint32_t n,const VkSubmitInfo2*s,VkFence f){++host_ops;return vkQueueSubmit2(q,n,s,f);}
static VkResult VKAPI_CALL spy_map(VkDevice d,VkDeviceMemory m,VkDeviceSize o,VkDeviceSize n,VkMemoryMapFlags f,void**p){++host_ops;return vkMapMemory(d,m,o,n,f,p);}
#define vkCreateImage spy_image
#define vkGetPhysicalDeviceFormatProperties spy_format
#define vkGetPhysicalDeviceImageFormatProperties spy_limits
#define vkCmdBeginRendering spy_begin
#define vkCmdPipelineBarrier2 spy_barrier
#define vkCreateGraphicsPipelines spy_pso
#define vkCmdDraw spy_draw
#define vkWaitForFences spy_wait
#define vkDeviceWaitIdle spy_idle
#define vkQueueSubmit2 spy_submit
#define vkMapMemory spy_map
#include "rhi_vulkan.c"
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t*load(const char*path,size_t*n){
    FILE*f=fopen(path,"rb");if(!f)return NULL;
    if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);
    if(l<48||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}
    uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}
    fclose(f);*n=(size_t)l;return p;
}
static int shader(const uint32_t*p,size_t size,uint32_t magic,unsigned count,unsigned push,rhi_pipeline_desc_t*out,rhi_auto_bind_t*bindings){
    CHECK(size>=48&&p[0]==magic&&p[3]==push&&p[4]==count);
    size_t cursor=12+count*3u;
    CHECK(cursor<=size/4);
    for(unsigned i=0;i<count;++i){
        bindings[i]=(rhi_auto_bind_t){p[12+3*i],p[13+3*i],p[14+3*i]};
    }
    *out=(rhi_pipeline_desc_t){0};out->auto_bind=bindings;out->auto_bind_count=count;out->push_size=push;
    const uint32_t*stage[4];size_t bytes[4];
    for(unsigned i=0;i<4;++i){CHECK(p[6+i]>=5&&p[6+i]<=size/4-cursor);stage[i]=p+cursor;bytes[i]=p[6+i]*4u;cursor+=p[6+i];}
    CHECK(cursor==size/4);
    out->vertex.bindless_spirv=stage[0];out->vertex.bindless_size=bytes[0];
    out->fragment.bindless_spirv=stage[1];out->fragment.bindless_size=bytes[1];
    out->vertex.fallback_spirv=stage[2];out->vertex.fallback_size=bytes[2];
    out->fragment.fallback_spirv=stage[3];out->fragment.fallback_size=bytes[3];return 0;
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
static int exercise(const rhi_pipeline_desc_t*prepass,const rhi_pipeline_desc_t*ao,const rhi_pipeline_desc_t*hdr_shader,unsigned force){
    rhi_device_desc_t desc={.backend=rhi_vulkan_backend(),.force_bindful_fallback=force,.enable_validation=1};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    rv_t*v=r->state;CHECK(v->headless&&(!force||!v->bindless)&&v->depth_format==VK_FORMAT_D32_SFLOAT);
    const uint32_t all=RHI_TARGET_CAP_R8_COLOR_ONLY|RHI_TARGET_CAP_DEPTH_ONLY_D32|RHI_TARGET_CAP_LOAD_PRESERVE;
    CHECK(rhi_target_capabilities(r)==all);
    for(format_fault=1;format_fault<=2;++format_fault)CHECK(!(rv_query_target_caps(v)&RHI_TARGET_CAP_DEPTH_ONLY_D32));
    format_fault=0;const VkFormat old_format=v->depth_format;v->depth_format=VK_FORMAT_X8_D24_UNORM_PACK32;
    CHECK(!(rv_query_target_caps(v)&RHI_TARGET_CAP_DEPTH_ONLY_D32));v->depth_format=old_format;
    const rhi_target_desc_t big={9,7,1,RHI_TARGET_FORMAT_RGBA16_FLOAT},half={5,4,1,RHI_TARGET_FORMAT_R8_UNORM};
    rhi_target_t target=0,small=0;rhi_texture_t color=0,depth=0,red=0;
    unsigned n=images,dep=depth_images;
    CHECK(rhi_create_target_with_depth(r,&big,&target,&color,&depth)==RHI_OK&&target&&color&&depth);
    CHECK(rhi_create_target(r,&half,&small,&red)==RHI_OK&&small&&red&&images==n+3&&depth_images==dep+1);
    rv_target_t*t=rv_target_find(v,target),*a=rv_target_find(v,small);
    CHECK(t&&a&&t->depth_image&&t->depth_texture==depth&&!a->depth_image);
    const rv_texture_t*color_slot=rv_find_texture(v,color),*depth_slot=rv_find_texture(v,depth);
    CHECK(color_slot&&depth_slot&&color_slot->color_owner==t&&depth_slot->depth_owner==t&&depth_slot->image==t->depth_image&&depth_slot->view==t->depth_view);
    expected_color_image=color_slot->image;expected_depth_image=t->depth_image;expected_depth_view=t->depth_view;
    rhi_raster_state_t rs={RHI_DEPTH_LESS,1,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t d=0,aw=0,hw=0,bad=99;
    v->target_caps&=~RHI_TARGET_CAP_DEPTH_ONLY_D32;
    CHECK(rhi_create_target_raster_pipeline(r,prepass,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&bad)==RHI_ERROR_UNSUPPORTED&&!bad);
    v->target_caps=all;expected_depth_pso=1;
    CHECK(rhi_create_target_raster_pipeline(r,prepass,&rs,RHI_TARGET_FORMAT_DEPTH_ONLY_D32,&d)==RHI_OK&&d);expected_depth_pso=0;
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
        CHECK(rhi_begin_frame(r)==RHI_OK);unsigned host_before=host_ops,query_before=format_queries;
        if(!f){CHECK(rhi_begin_target_pass(r,target,&dl)==RHI_ERROR_INVALID_STATE);
            CHECK(rhi_begin_target_pass(r,target,&hc)==RHI_ERROR_INVALID_STATE);
            CHECK(rhi_begin_target_pass(r,small,&al)==RHI_ERROR_INVALID_STATE);}
        spying_pass=1;expected_color=0;expected_depth=1;
        CHECK(rhi_begin_target_pass(r,target,&dc)==RHI_OK);
        CHECK(rhi_set_pipeline(r,hw)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,aw)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,d)==RHI_OK);
        const uint32_t cut_draw[]={b[0],b[2],0},keep_draw[]={b[1],b[3],1};
        CHECK(rhi_push_constants(r,cut_draw,sizeof cut_draw)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_push_constants(r,keep_draw,sizeof keep_draw)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK&&t->depth_layout==VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
        CHECK(t->layout==(f?VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL:VK_IMAGE_LAYOUT_UNDEFINED));
        if(!f)CHECK(rhi_begin_target_pass(r,target,&hl)==RHI_ERROR_INVALID_STATE);
        expected_depth=2;spying_load=1;CHECK(rhi_begin_target_pass(r,target,&dl)==RHI_OK&&rhi_end_target(r)==RHI_OK);spying_load=0;
        expected_color=1;expected_depth=0;CHECK(rhi_begin_target_pass(r,small,&ac)==RHI_OK);
        CHECK(rhi_set_pipeline(r,d)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,aw)==RHI_OK);
        unsigned old=draws;
        if(!f){CHECK(rhi_push_constants(r,&color,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE&&draws==old);}
        CHECK(rhi_push_constants(r,&red,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE&&draws==old);
        CHECK(rhi_push_constants(r,&depth,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        expected_color=2;spying_load=1;CHECK(rhi_begin_target_pass(r,small,&al)==RHI_OK&&rhi_end_target(r)==RHI_OK);spying_load=0;
        expected_color=1;expected_depth=2;spying_load=1;
        CHECK(rhi_begin_target_pass(r,target,&hc)==RHI_OK);spying_load=0;
        CHECK(rhi_set_pipeline(r,d)==RHI_ERROR_INVALID_STATE&&rhi_set_pipeline(r,hw)==RHI_OK);
        old=draws;CHECK(rhi_push_constants(r,&depth,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE&&draws==old);
        CHECK(rhi_push_constants(r,&red,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);
        expected_color=2;spying_load=1;CHECK(rhi_begin_target_pass(r,target,&hl)==RHI_OK&&rhi_end_target(r)==RHI_OK);spying_load=0;spying_pass=0;
        CHECK(t->depth_image==expected_depth_image&&t->depth_view==expected_depth_view&&t->depth_texture==depth);
        CHECK(images==n+3&&depth_images==dep+1&&!depth_only_color_barriers&&host_ops==host_before&&format_queries==query_before);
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
    CHECK(rhi_destroy_pipeline(r,d)==RHI_OK&&rhi_destroy_pipeline(r,aw)==RHI_OK&&rhi_destroy_pipeline(r,hw)==RHI_OK);
    for(unsigned i=0;i<4;++i)CHECK(rhi_destroy_buffer(r,b[i])==RHI_OK);
    printf("PASS Vulkan %s depth-only alpha/fade, same D32 half-ceil R8 and HDR LOAD, 40 red and 126 half4 pixels, no host ops or extra depth in chain\n",v->bindless?"bindless":"fallback");
    rhi_shutdown(r);return 0;
}
int main(int argc,char**argv){
    CHECK(argc==4);size_t pn,an,hn;uint32_t*p=load(argv[1],&pn),*a=load(argv[2],&an),*h=load(argv[3],&hn);CHECK(p&&a&&h);
    rhi_pipeline_desc_t pre,ao,hdr;rhi_auto_bind_t pb[2],ab[1],hb[1];
    CHECK(!shader(p,pn,0x31445348,2,12,&pre,pb)&&!shader(a,an,0x31505348,1,4,&ao,ab)&&!shader(h,hn,0x31505348,1,4,&hdr,hb));
    CHECK(pb[0].resource_type==RHI_RESOURCE_BUFFER&&pb[0].push_offset==0&&pb[1].resource_type==RHI_RESOURCE_BUFFER&&pb[1].push_offset==4);
    CHECK(ab[0].resource_type==RHI_RESOURCE_TEXTURE&&ab[0].push_offset==0&&hb[0].resource_type==RHI_RESOURCE_TEXTURE&&hb[0].push_offset==0);
    CHECK(!exercise(&pre,&ao,&hdr,0)&&!exercise(&pre,&ao,&hdr,1));
    CHECK(depth_psos==2&&depth_load_barriers==42&&color_load_barriers==28&&!depth_only_color_barriers);
    free(p);free(a);free(h);return 0;
}
