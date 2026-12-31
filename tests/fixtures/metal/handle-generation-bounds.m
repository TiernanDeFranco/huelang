// Fixture-only inclusion gives exact boundary injection without exposing a
// production debug/reset API. Each test runs in its own process and only
// advances unused counters; native allocations still use the real Metal API.
#define RHI_IMPLEMENTATION
#import "rhi_metal.m"
#include <stdio.h>
#include <stdlib.h>
#import <objc/runtime.h>
#define CHECK(x) do {if(!(x)){fprintf(stderr,"handle boundary line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static IMP real_texture;
static unsigned refused_depth;
static id<MTLTexture> fail_depth(id self,SEL cmd,MTLTextureDescriptor*desc){
    if(desc.pixelFormat==MTLPixelFormatDepth32Float){++refused_depth;return nil;}
    return ((id<MTLTexture>(*)(id,SEL,MTLTextureDescriptor*))real_texture)(self,cmd,desc);
}
static uint32_t counter(uint32_t slot){return atomic_load_explicit(&generations[slot],memory_order_relaxed);}
static void advance(uint32_t slot,uint32_t value){atomic_store_explicit(&generations[slot],value,memory_order_relaxed);}
static int cmp(const void*a,const void*b){
    uint32_t x=*(const uint32_t*)a,y=*(const uint32_t*)b;return x<y?-1:x>y?1:0;
}
int main(void){@autoreleasepool{
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=1};
    rhi_t*a=NULL,*b=NULL;
    CHECK(rhi_init(&desc,&a)==RHI_OK&&rhi_init(&desc,&b)==RHI_OK);
    MetalState*as=(MetalState*)rhi_backend_state_if(a,rhi_metal_backend()),*bs=(MetalState*)rhi_backend_state_if(b,rhi_metal_backend());
    CHECK(as&&bs);
    // Deterministically contend for a single global reservation. Another
    // device must not see the old counter as available or wait for the owner.
    MetalSlot claim,contested;
    CHECK(reserve_range(as,METAL_BUFFER,0,1,NULL,&claim)&&claim.previous==0);
    CHECK(!reserve_range(bs,METAL_TEXTURE,0,1,NULL,&contested));
    CHECK(counter(0)==METAL_GENERATION_RESERVED);
    cancel_slot(&claim);
    CHECK(counter(0)==0&&reserve_range(bs,METAL_TEXTURE,0,1,NULL,&contested));
    cancel_slot(&contested);CHECK(counter(0)==0);
    // Concurrent independent devices create and retire actual native buffers.
    // Even if both use the same physical index, no full handle can alias.
    enum{CHECKS=4000};
    uint32_t issued[2][CHECKS];
    uint32_t error[2]={0};uint32_t*errors=error;
    uint32_t *all=&issued[0][0];
    rhi_t *devices[2]={a,b};rhi_t **d=devices;
    dispatch_apply(2,dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^(size_t i){
        @autoreleasepool{
            const uint32_t value=42;rhi_buffer_desc_t bd={4,&value};
            for(unsigned j=0;j<CHECKS;++j){
                rhi_buffer_t h=0;
                if(rhi_create_buffer(d[i],&bd,&h)!=RHI_OK||!h||rhi_destroy_buffer(d[i],h)!=RHI_OK){errors[i]=1;break;}
                all[i*CHECKS+j]=h;
            }
        }
    });
    CHECK(!error[0]&&!error[1]);
    qsort(all,CHECKS*2,sizeof(*all),cmp);
    for(unsigned i=1;i<CHECKS*2;++i)CHECK(all[i]!=all[i-1]);
    // The final representable generation is valid once, then only that slot
    // retires on every device. No wrap, zero, or stale identity reissue.
    advance(0,METAL_GENERATION_MAX-1);advance(1,METAL_GENERATION_MAX);
    const uint32_t value=7;rhi_buffer_desc_t bd={4,&value};
    rhi_buffer_t final=0,successor=0;
    CHECK(rhi_create_buffer(a,&bd,&final)==RHI_OK);
    CHECK(final==((METAL_GENERATION_MAX<<12)|0u)&&counter(0)==METAL_GENERATION_MAX);
    CHECK(rhi_destroy_buffer(b,final)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(a,final)==RHI_OK);
    CHECK(rhi_create_buffer(b,&bd,&successor)==RHI_OK&&(successor&RHI_HANDLE_SLOT_MASK)==2);
    CHECK(rhi_destroy_buffer(b,final)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(b,successor)==RHI_OK);
    // A failed native upload must roll back both the generation and the
    // transient round-robin cursor and leave the primary span untouched.
    as->next_upload=2;
    uint32_t upload_slot=METAL_PERSISTENT_BUFFERS+2;
    uint32_t before=counter(upload_slot);
    CHECK(rhi_begin_frame(a)==RHI_OK);
    size_t available=hue_metal_frame_available(as->ring);
    const size_t oversized=(size_t)METAL_UPLOAD_MAX_BYTES+1;
    void*bytes=calloc(oversized,1);CHECK(bytes);
    rhi_buffer_t upload=123;
    CHECK(rhi_upload_buffer(a,bytes,oversized,&upload)==RHI_ERROR_LIMIT&&!upload);
    free(bytes);
    CHECK(counter(upload_slot)==before&&as->next_upload==2&&hue_metal_frame_available(as->ring)==available);
    CHECK(rhi_upload_buffer(a,&value,sizeof(value),&upload)==RHI_OK);
    CHECK((upload&RHI_HANDLE_SLOT_MASK)==upload_slot&&upload>>12==before+1&&as->next_upload==3);
    CHECK(rhi_end_frame(a)==RHI_OK);
    CHECK(rhi_destroy_buffer(a,upload)==RHI_ERROR_INVALID_HANDLE);
    // Inject failure during actual target creation after the native color
    // allocation succeeded but before depth is available.
    const uint32_t old_target=counter(METAL_TARGET_HANDLE_BASE),old2=counter(2),old3=counter(3);
    rhi_target_desc_t fault_desc={4,4,1,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t fault_target=123;rhi_texture_t fault_color=123,fault_depth=123;
    Method allocate=class_getInstanceMethod([bs->device class],@selector(newTextureWithDescriptor:));CHECK(allocate);
    real_texture=method_setImplementation(allocate,(IMP)fail_depth);CHECK(real_texture);
    rhi_result_t fault=rhi_create_target_with_depth(b,&fault_desc,&fault_target,&fault_color,&fault_depth);
    method_setImplementation(allocate,real_texture);
    CHECK(fault==RHI_ERROR_OUT_OF_MEMORY&&refused_depth==1&&!fault_target&&!fault_color&&!fault_depth);
    CHECK(counter(METAL_TARGET_HANDLE_BASE)==old_target&&counter(2)==old2&&counter(3)==old3);
    CHECK(!bs->rows[METAL_TARGET_ROW_BASE].handle&&!bs->rows[METAL_TEXTURE_ROW_BASE+2].handle&&!bs->rows[METAL_TEXTURE_ROW_BASE+3].handle);
    // Only one unretired texture slot remains. Target plus color/depth
    // must fail without consuming the separate target or texture identity.
    for(unsigned i=3;i<METAL_TEXTURE_HEAP;++i)advance(i,METAL_GENERATION_MAX);
    const uint32_t before2=counter(2),before_target=counter(METAL_TARGET_HANDLE_BASE);
    rhi_target_desc_t td={4,4,1,RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t target=123;rhi_texture_t color=123,depth=123;
    CHECK(rhi_create_target_with_depth(b,&td,&target,&color,&depth)==RHI_ERROR_LIMIT);
    CHECK(!target&&!color&&!depth&&counter(2)==before2&&counter(METAL_TARGET_HANDLE_BASE)==before_target);
    CHECK(rhi_create_target(b,&td,&target,&color)==RHI_OK&&target&&color);
    CHECK((target&RHI_HANDLE_SLOT_MASK)==METAL_TARGET_HANDLE_BASE&&(color&RHI_HANDLE_SLOT_MASK)==2);
    CHECK(target>>12==before_target+1&&color>>12==before2+1);
    // The one remaining numeric shader index is still independently
    // available for a buffer. Its generation must differ from the texture.
    rhi_buffer_t buffer=0;CHECK(rhi_create_buffer(b,&bd,&buffer)==RHI_OK);
    CHECK((buffer&RHI_HANDLE_SLOT_MASK)==2&&buffer!=color);
    CHECK(rhi_destroy_texture(b,buffer)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(b,color)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_target(b,target)==RHI_OK&&rhi_destroy_buffer(b,buffer)==RHI_OK);
    // All slots can exhaust cleanly without changing counters or issuing a
    // zero handle. Retiring an already exhausted slot cannot yield reuse.
    rhi_buffer_t refused=123;
    for(unsigned i=0;i<METAL_GENERATION_SLOTS;++i)advance(i,METAL_GENERATION_MAX);
    CHECK(rhi_create_buffer(a,&bd,&refused)==RHI_ERROR_LIMIT&&!refused);
    CHECK(rhi_create_target(b,&td,&target,&color)==RHI_ERROR_LIMIT&&!target&&!color);
    CHECK(rhi_begin_frame(b)==RHI_OK);
    available=hue_metal_frame_available(bs->ring);
    CHECK(rhi_upload_buffer(b,&value,sizeof(value),&refused)==RHI_ERROR_LIMIT&&!refused);
    CHECK(hue_metal_frame_available(bs->ring)==available);
    CHECK(rhi_end_frame(b)==RHI_OK);
    for(unsigned i=0;i<METAL_GENERATION_SLOTS;++i)CHECK(counter(i)==METAL_GENERATION_MAX);
    rhi_shutdown(a);rhi_shutdown(b);
    printf("PASS final generation, globally retired slots, 8000 concurrent native buffer handles, reservation, capacity and target OOM rollback\n");
    return 0;
}}
