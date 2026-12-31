/* Actual R8 color attachment and GPU texture reads, not a CPU conversion. */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned images,depth_images,draws,host_ops,expected_r8_pass,r8_passes,format_fault;
static VkResult VKAPI_CALL spy_image(VkDevice d,const VkImageCreateInfo*i,const VkAllocationCallbacks*a,VkImage*out){
    ++images;if(i->usage&VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT)++depth_images;
    return vkCreateImage(d,i,a,out);
}
static void VKAPI_CALL spy_format(VkPhysicalDevice d,VkFormat f,VkFormatProperties*p){
    vkGetPhysicalDeviceFormatProperties(d,f,p);
    if(f==VK_FORMAT_R8_UNORM&&format_fault==1)p->optimalTilingFeatures&=~VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
}
static VkResult VKAPI_CALL spy_limits(VkPhysicalDevice d,VkFormat f,VkImageType t,VkImageTiling ti,VkImageUsageFlags u,VkImageCreateFlags c,VkImageFormatProperties*p){
    if(f==VK_FORMAT_R8_UNORM&&format_fault==2)return VK_ERROR_FORMAT_NOT_SUPPORTED;
    return vkGetPhysicalDeviceImageFormatProperties(d,f,t,ti,u,c,p);
}
static void VKAPI_CALL spy_begin(VkCommandBuffer c,const VkRenderingInfo*i){
    if(expected_r8_pass){
        if(i->colorAttachmentCount!=1||i->pDepthAttachment||i->pStencilAttachment)abort();
        ++r8_passes;
    }
    vkCmdBeginRendering(c,i);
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
static int shader(const uint32_t*p,size_t size,unsigned count,unsigned push,rhi_pipeline_desc_t*out,rhi_auto_bind_t*bindings){
    CHECK(size>=48&&p[0]==0x31505348&&p[3]==push&&p[4]==count);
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
static int exercise(const rhi_pipeline_desc_t*writer,const rhi_pipeline_desc_t*sampler,unsigned force){
    rhi_device_desc_t desc={.backend=rhi_vulkan_backend(),.force_bindful_fallback=force,.enable_validation=1};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    rv_t*v=r->state;CHECK(v->headless&&(rhi_target_capabilities(r)&RHI_TARGET_CAP_R8_COLOR_ONLY)!=0);
    CHECK(!force||!v->bindless);
    const rhi_target_desc_t td={5,3,1,RHI_TARGET_FORMAT_R8_UNORM};
    const rhi_target_desc_t gd={5,3,1,RHI_TARGET_FORMAT_RGBA8_SRGB};
    rhi_target_t small=99,rgba=0;rhi_texture_t red=99,color=0,depth=99;
    rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};
    rhi_pipeline_t wrong=99,write=0,sample=0,feedback=0;
    unsigned n=images,dep=depth_images;
    for(format_fault=1;format_fault<=2;++format_fault){
        CHECK(!(rv_query_target_caps(v)&RHI_TARGET_CAP_R8_COLOR_ONLY));
        CHECK(rhi_target_capabilities(r)&RHI_TARGET_CAP_R8_COLOR_ONLY); /* immutable actual selected snapshot */
        CHECK(rhi_create_target(r,&td,&small,&red)==RHI_ERROR_UNSUPPORTED&&!small&&!red);
        CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&wrong)==RHI_ERROR_UNSUPPORTED&&!wrong);
    }
    format_fault=0;CHECK(images==n&&depth_images==dep);
    CHECK(rhi_create_target_with_depth(r,&td,&small,&red,&depth)==RHI_ERROR_INVALID_ARGUMENT&&!small&&!red&&!depth);
    CHECK(rhi_create_target(r,&td,&small,&red)==RHI_OK&&small&&red&&images==n+1&&depth_images==dep);
    rv_target_t*t=rv_target_find(v,small);CHECK(t&&t->color_format==VK_FORMAT_R8_UNORM&&!t->depth_image&&!t->depth_view&&!t->depth_memory&&!t->depth_texture);
    const rv_texture_t*tex=rv_find_texture(v,red);CHECK(tex&&tex->color_owner==t&&tex->image);
    CHECK(rhi_target_color_format(r,small)==RHI_TARGET_FORMAT_R8_UNORM);
    CHECK(rhi_create_target_with_depth(r,&gd,&rgba,&color,&depth)==RHI_OK&&color&&depth&&depth_images==dep+1);
    CHECK(rhi_target_color_format(r,rgba)==RHI_TARGET_FORMAT_RGBA8_SRGB);
    CHECK(rhi_destroy_texture(r,red)==RHI_ERROR_INVALID_STATE);
    rs.depth_compare=RHI_DEPTH_ALWAYS;
    CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&wrong)==RHI_ERROR_INVALID_ARGUMENT&&!wrong);
    rs.depth_compare=RHI_DEPTH_OFF;
    CHECK(rhi_create_target_raster_pipeline(r,writer,&rs,RHI_TARGET_FORMAT_R8_UNORM,&write)==RHI_OK);
    CHECK(rhi_create_target_raster_pipeline(r,sampler,&rs,RHI_TARGET_FORMAT_R8_UNORM,&feedback)==RHI_OK);
    CHECK(rhi_create_target_raster_pipeline(r,sampler,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&sample)==RHI_OK);
    const rhi_sampler_desc_t sd={RHI_FILTER_LINEAR,RHI_ADDRESS_CLAMP};
    rhi_sampler_t filter=0;CHECK(rhi_create_sampler(r,&sd,&filter)==RHI_OK);
    uint8_t bytes[21];memset(bytes,0xa5,sizeof bytes);rhi_target_readback_desc_t rb={bytes,sizeof bytes,7};
    CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_INVALID_STATE);
    const uint32_t handles[]={red,filter};const float clear[]={0,1,1,0};
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,rgba,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,sample)==RHI_OK&&rhi_push_constants(r,handles,8)==RHI_OK);
    unsigned old=draws;CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE&&draws==old);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    for(uint32_t mode=0;mode<7;++mode){
        CHECK(rhi_begin_frame(r)==RHI_OK);unsigned host_before=host_ops;
        expected_r8_pass=1;CHECK(rhi_begin_target(r,small,clear)==RHI_OK);expected_r8_pass=0;
        CHECK(rhi_set_pipeline(r,sample)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,feedback)==RHI_OK&&rhi_push_constants(r,handles,8)==RHI_OK);
        old=draws;CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_STATE&&draws==old);
        CHECK(rhi_set_pipeline(r,write)==RHI_OK&&rhi_push_constants(r,&mode,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK);
        CHECK(rhi_end_target(r)==RHI_OK);
        CHECK(rhi_begin_target(r,rgba,clear)==RHI_OK&&rhi_set_pipeline(r,sample)==RHI_OK&&rhi_push_constants(r,handles,8)==RHI_OK);
        CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&host_ops==host_before);
        CHECK(rhi_end_frame(r)==RHI_OK);
        if(mode==0||mode==6)CHECK(!check_pixels(r,small,rgba,mode));
    }
    rb.row_pitch=4;CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_INVALID_ARGUMENT);
    rb.row_pitch=7;rb.size=20;CHECK(rhi_target_readback(r,small,&rb)==RHI_ERROR_LIMIT);
    for(unsigned i=0;i<sizeof bytes;++i)CHECK(bytes[i]==0xa5);
    CHECK(rhi_destroy_target(r,small)==RHI_OK&&rhi_target_color_format(r,small)==UINT32_MAX);
    rhi_target_t reuse=0;rhi_texture_t next=0;
    CHECK(rhi_create_target(r,&td,&reuse,&next)==RHI_OK&&reuse!=small&&next!=red);
    CHECK(!rv_target_find(v,small)&&!rv_find_texture(v,red)&&rv_target_find(v,reuse)->depth_image==VK_NULL_HANDLE);
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,rgba,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,sample)==RHI_OK&&rhi_push_constants(r,handles,8)==RHI_OK);
    old=draws;CHECK(rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE&&draws==old);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_target(r,reuse)==RHI_OK&&rhi_destroy_target(r,rgba)==RHI_OK);
    CHECK(rhi_destroy_pipeline(r,write)==RHI_OK&&rhi_destroy_pipeline(r,feedback)==RHI_OK&&rhi_destroy_pipeline(r,sample)==RHI_OK&&rhi_destroy_sampler(r,filter)==RHI_OK);
    printf("PASS Vulkan %s R8: native color-only, 30 exact red and RGBA sampled pixels, seven frames, no host roundtrip between passes, stale/unguarded input denied\n",v->bindless?"bindless":"fallback");
    rhi_shutdown(r);return 0;
}
int main(int argc,char**argv){
    CHECK(argc==3);size_t wn,sn;uint32_t*w=load(argv[1],&wn),*s=load(argv[2],&sn);CHECK(w&&s);
    rhi_pipeline_desc_t write,sample;rhi_auto_bind_t bindings[2];
    CHECK(!shader(w,wn,0,4,&write,NULL)&&!shader(s,sn,2,8,&sample,bindings));
    CHECK(bindings[0].resource_type==RHI_RESOURCE_TEXTURE&&bindings[0].push_offset==0&&
          bindings[1].resource_type==RHI_RESOURCE_SAMPLER&&bindings[1].push_offset==4);
    CHECK(!exercise(&write,&sample,0)&&!exercise(&write,&sample,1)&&r8_passes==14);
    free(w);free(s);return 0;
}
