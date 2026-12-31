/* GPU-resident compute A -> B -> raster. Intercept host synchronization and
 * mapping calls only in this test TU; real Vulkan dispatches are unchanged. */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
static unsigned host_ops, accepted_transfer, intercepted_transfer;
static VkFence fail_transfer;
static VkResult VKAPI_CALL spy_wait(VkDevice d,uint32_t n,const VkFence*f,VkBool32 a,uint64_t t){++host_ops;if(fail_transfer&&accepted_transfer&&n==1&&f[0]==fail_transfer){++intercepted_transfer;return VK_ERROR_UNKNOWN;}return vkWaitForFences(d,n,f,a,t);}
static VkResult VKAPI_CALL spy_idle(VkDevice d){++host_ops;return vkDeviceWaitIdle(d);}
static VkResult VKAPI_CALL spy_submit(VkQueue q,uint32_t n,const VkSubmitInfo2*s,VkFence f){++host_ops;VkResult result=vkQueueSubmit2(q,n,s,f);if(result==VK_SUCCESS&&fail_transfer&&f==fail_transfer)++accepted_transfer;return result;}
static VkResult VKAPI_CALL spy_map(VkDevice d,VkDeviceMemory m,VkDeviceSize o,VkDeviceSize n,VkMemoryMapFlags f,void**p){++host_ops;return vkMapMemory(d,m,o,n,f,p);}
static VkResult VKAPI_CALL spy_alloc(VkDevice d,const VkMemoryAllocateInfo*i,const VkAllocationCallbacks*c,VkDeviceMemory*m){++host_ops;return vkAllocateMemory(d,i,c,m);}
static VkResult VKAPI_CALL spy_sets(VkDevice d,const VkDescriptorSetAllocateInfo*i,VkDescriptorSet*s){++host_ops;return vkAllocateDescriptorSets(d,i,s);}
#define vkWaitForFences spy_wait
#define vkDeviceWaitIdle spy_idle
#define vkQueueSubmit2 spy_submit
#define vkMapMemory spy_map
#define vkAllocateMemory spy_alloc
#define vkAllocateDescriptorSets spy_sets
#include "rhi_vulkan.c"
#undef vkWaitForFences
#undef vkDeviceWaitIdle
#undef vkQueueSubmit2
#undef vkMapMemory
#undef vkAllocateMemory
#undef vkAllocateDescriptorSets
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t*load(const char*name,size_t*n){FILE*f=fopen(name,"rb");if(!f)return NULL;if(fseek(f,0,SEEK_END)){fclose(f);return NULL;}long l=ftell(f);if(l<20||l>16*1024*1024||l%4||fseek(f,0,SEEK_SET)){fclose(f);return NULL;}uint32_t*p=malloc((size_t)l);if(!p||fread(p,1,(size_t)l,f)!=(size_t)l){free(p);p=NULL;}fclose(f);*n=(size_t)l;return p;}
static unsigned srgb(float x){float y=x<=.0031308f?12.92f*x:1.055f*powf(x,1.f/2.4f)-.055f;return (unsigned)(y*255+.5f);}
static int malformed(rhi_t*r,const uint32_t*code,size_t n){
    uint32_t *copy=malloc(n);CHECK(copy);rhi_pipeline_t p=99;
    memcpy(copy,code,n);copy[10]+=4;copy[12]=copy[10]*copy[11];CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);copy[9]=3;CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);copy[11]++;copy[12]=copy[10]*copy[11];CHECK(rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    memcpy(copy,code,n);size_t start=8+7*copy[5];int changed=0;for(size_t i=start+5;i<n/4;){uint32_t len=copy[i]>>16;CHECK(len);if((copy[i]&65535)==72&&len==5&&copy[i+2]==1&&copy[i+3]==35){copy[i+4]=2;changed=1;break;}i+=len;}CHECK(changed&&rhi_create_resident_pipeline(r,copy,n,&p)==RHI_ERROR_INVALID_ARGUMENT&&!p);
    free(copy);return 0;
}
static void log_message(void*u,const char*m){unsigned*err=u;if(strstr(m,"Vulkan validation error"))++*err;fprintf(stderr,"%s\n",m);}
static int exercise(const uint32_t*a,size_t an,const uint32_t*b,size_t bn,const uint32_t*g,size_t gn,unsigned force,const uint32_t*wrong,size_t wrongn){
    unsigned errors=0;rhi_device_desc_t d={.backend=rhi_vulkan_backend(),.force_bindful_fallback=force,.enable_validation=1,.log=log_message,.log_user=&errors};rhi_t*r=NULL,*other=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r&&rhi_init(&d,&other)==RHI_OK&&other);
    rhi_resident_limits_t limits={0};CHECK(rhi_resident_limits(r,&limits)==RHI_OK&&limits.max_bindings>=2&&limits.max_dispatches_per_frame==64);
    rv_t *ctx=r->state;CHECK(ctx->headless&&(!force||!ctx->bindless));
    if(wrong){rhi_pipeline_t refused=99;CHECK(rhi_create_resident_pipeline(r,wrong,wrongn,&refused)==RHI_ERROR_UNSUPPORTED&&!refused);}
    rhi_pipeline_t first=0,second=0,foreign=0;CHECK(rhi_create_resident_pipeline(r,a,an,&first)==RHI_OK&&rhi_create_resident_pipeline(r,b,bn,&second)==RHI_OK&&rhi_create_resident_pipeline(other,a,an,&foreign)==RHI_OK&&first!=foreign);
    CHECK(!malformed(r,a,an));
    uint32_t data[35*12]={0};for(uint32_t i=0;i<35;++i){float c[4]={.5f+(i%2)*.25f,.25f+(i%3)*.125f,.75f,.5f};memcpy(data+12*i+4,c,sizeof c);data[12*i+8]=1;}
    rhi_storage_desc_t sd={sizeof data,data,RHI_STORAGE_READ};rhi_buffer_t seed=0,moved=0,final=0,other_seed=0,short_buf=0,legacy=0;
    CHECK(rhi_create_resident_storage(r,&sd,&seed)==RHI_OK&&rhi_create_resident_storage(other,&sd,&other_seed)==RHI_OK&&seed!=other_seed);
    sd.data=NULL;sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;CHECK(rhi_create_resident_storage(r,&sd,&moved)==RHI_OK&&rhi_create_resident_storage(r,&sd,&final)==RHI_OK);sd.size=4;CHECK(rhi_create_resident_storage(r,&sd,&short_buf)==RHI_OK);
    rhi_buffer_desc_t ordinary={sizeof data,data};CHECK(rhi_create_buffer(r,&ordinary,&legacy)==RHI_OK);
    CHECK(g[0]==0x31505348u&&g[3]==4&&g[4]==1&&g[12]==0&&g[13]==0&&g[14]==0);size_t cursor=15;const uint32_t*stages[4];size_t sizes[4];for(unsigned i=0;i<4;++i){size_t n=g[6+i];CHECK(n>=5&&n<=(gn/4-cursor));stages[i]=g+cursor;sizes[i]=n*4;cursor+=n;}CHECK(cursor==gn/4);
    rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};rhi_pipeline_desc_t shader={0};shader.push_size=4;shader.auto_bind=&binding;shader.auto_bind_count=1;shader.vertex.bindless_spirv=stages[0];shader.vertex.bindless_size=sizes[0];shader.fragment.bindless_spirv=stages[1];shader.fragment.bindless_size=sizes[1];shader.vertex.fallback_spirv=stages[2];shader.vertex.fallback_size=sizes[2];shader.fragment.fallback_spirv=stages[3];shader.fragment.fallback_size=sizes[3];
    rhi_target_desc_t td={7,5,0,RHI_TARGET_FORMAT_RGBA8_SRGB};rhi_target_t target=0;rhi_texture_t tex=0;CHECK(rhi_create_target(r,&td,&target,&tex)==RHI_OK);rhi_raster_state_t rs={RHI_DEPTH_OFF,0,RHI_BLEND_OPAQUE,RHI_CULL_NONE,RHI_FRONT_CCW};rhi_pipeline_t draw=0;CHECK(rhi_create_target_raster_pipeline(r,&shader,&rs,RHI_TARGET_FORMAT_RGBA8_SRGB,&draw)==RHI_OK);
    rhi_buffer_t ab[]={seed,moved},bc[]={moved,final};CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_INVALID_STATE);
    for(unsigned frame=0;frame<5;++frame){CHECK(rhi_begin_frame(r)==RHI_OK);if(frame==4){float alpha=.75f;for(unsigned i=0;i<35;++i)CHECK(rhi_update_buffer(r,seed,12*i*4+7*4,&alpha,4)==RHI_OK);}
        unsigned calls=host_ops;CHECK(rhi_dispatch_resident(r,foreign,ab,2,5)==RHI_ERROR_INVALID_HANDLE);
        rhi_buffer_t bad[]={other_seed,moved};CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_HANDLE);bad[0]=legacy;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_HANDLE);bad[0]=seed;bad[1]=seed;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);bad[0]=moved;bad[1]=moved;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);bad[0]=seed;bad[1]=short_buf;CHECK(rhi_dispatch_resident(r,first,bad,2,5)==RHI_ERROR_INVALID_ARGUMENT);
        CHECK(rhi_dispatch_resident(r,first,ab,2,4)==RHI_ERROR_INVALID_ARGUMENT&&rhi_dispatch_resident(r,first,ab,1,5)==RHI_ERROR_INVALID_ARGUMENT);
        if(frame==0||frame==2){for(unsigned i=0;i<62;++i)CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_OK);}
        CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_OK&&rhi_dispatch_resident(r,second,bc,2,5)==RHI_OK&&host_ops==calls);
        if(frame==0||frame==2)CHECK(ctx->resident_cursor==64&&rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_LIMIT&&host_ops==calls);
        const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,target,clear)==RHI_OK);CHECK(rhi_dispatch_resident(r,first,ab,2,5)==RHI_ERROR_INVALID_STATE&&rv_resident_dispatch(ctx,first,ab,2,5)==RHI_ERROR_INVALID_STATE);
        CHECK(rhi_set_pipeline(r,draw)==RHI_OK&&rhi_push_constants(r,&final,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    }
    /* Destroy referenced intermediates/pipeline before the final readback;
     * pending GPU references must retain ownership until the fence completes. */
    CHECK(rhi_destroy_resident_pipeline(r,first)==RHI_OK&&rhi_destroy_buffer(r,moved)==RHI_OK);
    CHECK(rhi_destroy_resident_pipeline(r,first)==RHI_ERROR_INVALID_HANDLE&&rhi_destroy_buffer(r,moved)==RHI_ERROR_INVALID_HANDLE);
    uint8_t pixels[5*32];memset(pixels,0xa5,sizeof pixels);rhi_target_readback_desc_t rb={pixels,sizeof pixels,32};CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y){for(unsigned x=0;x<7;++x){unsigned i=y*7+x;unsigned expected[]={srgb((.5f+(i%2)*.25f)*.5f),srgb(.25f+(i%3)*.125f),srgb(.75f*.25f),191};for(unsigned c=0;c<4;++c)CHECK(abs((int)pixels[32*y+4*x+c]-(int)expected[c])<=1);}for(unsigned x=28;x<32;++x)CHECK(pixels[32*y+x]==0xa5);}
    /* A completed fence lets the same slot safely reissue a different ID.
     * The new null-data storage is GPU-zeroed; prove zero through compute and raster. */
    rhi_buffer_t zero=0,reused=0;sd.size=sizeof data;sd.access=RHI_STORAGE_READ;CHECK(rhi_create_resident_storage(r,&sd,&zero)==RHI_OK);
    CHECK((zero&RHI_HANDLE_SLOT_MASK)==(moved&RHI_HANDLE_SLOT_MASK)&&zero!=moved);
    sd.access=RHI_STORAGE_READ|RHI_STORAGE_WRITE;CHECK(rhi_create_resident_storage(r,&sd,&reused)==RHI_OK);
    rhi_pipeline_t again=0;CHECK(rhi_create_resident_pipeline(r,a,an,&again)==RHI_OK&&again!=first&&(again&RHI_HANDLE_SLOT_MASK)==(first&RHI_HANDLE_SLOT_MASK));
    rhi_buffer_t az[]={zero,reused},bz[]={reused,final};CHECK(rhi_begin_frame(r)==RHI_OK);
    unsigned before_zero=host_ops;CHECK(rhi_dispatch_resident(r,first,az,2,5)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_dispatch_resident(r,again,ab,2,5)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_dispatch_resident(r,again,az,2,5)==RHI_OK&&rhi_dispatch_resident(r,second,bz,2,5)==RHI_OK&&host_ops==before_zero);
    const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,draw)==RHI_OK&&rhi_push_constants(r,&final,4)==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    memset(pixels,0xa5,sizeof pixels);CHECK(rhi_target_readback(r,target,&rb)==RHI_OK);
    for(unsigned y=0;y<5;++y)for(unsigned x=0;x<7;++x){unsigned i=32*y+4*x;CHECK(pixels[i]==0&&pixels[i+1]==255&&pixels[i+2]==0&&pixels[i+3]==255);}
    CHECK(rhi_destroy_resident_pipeline(r,again)==RHI_OK&&rhi_destroy_buffer(r,zero)==RHI_OK&&rhi_destroy_buffer(r,reused)==RHI_OK);
    rhi_buffer_t ordinary_reuse=0;CHECK(rhi_create_buffer(r,&ordinary,&ordinary_reuse)==RHI_OK);
    CHECK((ordinary_reuse&RHI_HANDLE_SLOT_MASK)==(moved&RHI_HANDLE_SLOT_MASK)&&rv_handle_generation(ordinary_reuse)==1&&rhi_destroy_buffer(r,ordinary_reuse)==RHI_OK);
    puts("PASS cap 64/65, frame-ring reuse, stale generation, actual GPU zero initialization");
    CHECK(rhi_destroy_resident_pipeline(r,second)==RHI_OK&&rhi_destroy_buffer(r,seed)==RHI_OK&&rhi_destroy_buffer(r,final)==RHI_OK&&rhi_destroy_buffer(r,short_buf)==RHI_OK&&rhi_destroy_buffer(r,legacy)==RHI_OK&&rhi_destroy_pipeline(r,draw)==RHI_OK&&rhi_destroy_target(r,target)==RHI_OK);
    rhi_shutdown(other);rhi_shutdown(r);CHECK(!errors);printf("PASS resident two compute stages -> raster: 35 GPU-only pixels, five frames, force=%u, no host map/wait/submit inside dispatch\n",force);return 0;
}
static int accepted_creation_failure(void){
    unsigned errors=0;rhi_device_desc_t d={.backend=rhi_vulkan_backend(),.log=log_message,.log_user=&errors};rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK);rv_t *v=r->state;
    uint32_t bytes[4]={1,2,3,4};rhi_storage_desc_t sd={sizeof bytes,bytes,RHI_STORAGE_READ};rhi_buffer_t h=99;fail_transfer=v->resources.transfer_fence;accepted_transfer=intercepted_transfer=0;
    CHECK(rhi_create_resident_storage(r,&sd,&h)==RHI_ERROR_BACKEND&&!h&&accepted_transfer==1&&intercepted_transfer==1);
    CHECK(v->failed&&v->resources.transfer_pending&&v->resources.transfer_buffer.buffer&&v->resources.transfer_buffer.memory&&v->resources.transfer_staging.buffer&&v->resources.transfer_staging.memory);
    CHECK(!v->resources.buffers[0].buffer&&rhi_begin_frame(r)==RHI_ERROR_BACKEND);
    CHECK(rhi_create_resident_storage(r,&sd,&h)==RHI_ERROR_BACKEND&&!h);
    /* Test-only restore real completion; the shutdown path proves the queue
     * drained before releasing objects. No production recovery/reuse. */
    fail_transfer=VK_NULL_HANDLE;rhi_shutdown(r);CHECK(!errors);puts("PASS accepted creation transfer failure retains staging and destination until verified shutdown");return 0;
}
int main(int argc,char**argv){size_t an,bn,gn,wn=0;CHECK(argc==4||argc==5);uint32_t*a=load(argv[1],&an),*b=load(argv[2],&bn),*g=load(argv[3],&gn),*w=argc==5?load(argv[4],&wn):NULL;CHECK(a&&b&&g&&(argc==4||w));CHECK(!exercise(a,an,b,bn,g,gn,0,w,wn)&&!exercise(a,an,b,bn,g,gn,1,w,wn)&&!accepted_creation_failure());free(a);free(b);free(g);free(w);return 0;}
