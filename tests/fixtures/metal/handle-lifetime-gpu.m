#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <unistd.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"handle lifetime line %d: %s\n",__LINE__,#x);return 1;} } while(0)

enum {DEFAULT_FRAMES=5500,UPLOADS=200};
static int compare_handles(const void *a,const void *b){
    uint32_t x=*(const uint32_t*)a,y=*(const uint32_t*)b;
    return x<y?-1:x>y?1:0;
}
static int begin_ready(rhi_t*r){
    for(unsigned i=0;i<10000;++i){
        rhi_result_t result=rhi_begin_frame(r);
        if(result!=RHI_SKIP)return result;
        usleep(100);
    }
    return RHI_ERROR_BACKEND;
}
static int draw_after_stress(rhi_t*r,rhi_t*other,rhi_pipeline_t pipe,rhi_target_t target,rhi_buffer_t stale,rhi_buffer_t foreign){
    CHECK(begin_ready(r)==RHI_OK);
    const uint32_t idx[]={0,1,2};
    rhi_buffer_t new_index=0;
    CHECK(rhi_upload_buffer(r,idx,sizeof(idx),&new_index)==RHI_OK&&new_index!=stale&&new_index!=foreign);
    const float clear[]={0,0,0,1},color[]={1,0,1,1};
    CHECK(rhi_begin_target(r,target,clear)==RHI_OK);
    CHECK(rhi_set_pipeline(r,pipe)==RHI_OK);
    CHECK(rhi_push_constants(r,color,sizeof(color))==RHI_OK);
    CHECK(rhi_draw_indexed(r,stale,3,0,0,1,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_draw_indexed(r,foreign,3,0,0,1,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_draw_indexed(r,new_index,3,0,0,1,0)==RHI_OK);
    CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_buffer(other,new_index)==RHI_ERROR_INVALID_HANDLE);
    uint8_t pixels[32*32*4];rhi_target_readback_desc_t rd={pixels,sizeof(pixels),32*4};
    CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
    for(unsigned i=0;i<32*32;++i){
        uint8_t*c=pixels+i*4;
        CHECK(c[0]==255&&c[1]==0&&c[2]==255&&c[3]==255);
    }
    rhi_stats_t stats;CHECK(rhi_stats(r,&stats)==RHI_OK&&stats.draws==1&&stats.gpu_ns>0);
    return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==4||argc==5);
    unsigned frames=argc==5?(unsigned)strtoul(argv[4],NULL,10):DEFAULT_FRAMES;
    CHECK(frames>=2&&frames<=10000);
    const unsigned total=frames*UPLOADS;
    uint8_t used_slots[2][256]={0};
    NSData*lib=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];CHECK(lib);
    rhi_metal_shader_t v={.library=lib.bytes,.library_size=lib.length,.entry=argv[2],.draw_size=16},f=v;f.entry=argv[3];
    rhi_pipeline_desc_t pipeline={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.push_size=16};
    rhi_t *device[2]={0};rhi_pipeline_t pipe[2];rhi_target_t target[2];rhi_buffer_t fixed[2],first[2]={0},last[2]={0};
    rhi_texture_t unused;
    rhi_target_desc_t td={32,32,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    const uint32_t data[]={0,1,2};
    rhi_buffer_desc_t bd={sizeof(data),data};
    for(unsigned i=0;i<2;++i){
        rhi_device_desc_t d={.backend=rhi_metal_backend(),.force_bindful_fallback=i};
        CHECK(rhi_init(&d,&device[i])==RHI_OK);
        CHECK(rhi_create_pipeline(device[i],&pipeline,&pipe[i])==RHI_OK);
        CHECK(rhi_create_target(device[i],&td,&target[i],&unused)==RHI_OK);
        CHECK(rhi_create_buffer(device[i],&bd,&fixed[i])==RHI_OK);
    }
    CHECK(rhi_destroy_buffer(device[0],fixed[1])==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(device[1],fixed[0])==RHI_ERROR_INVALID_HANDLE);
    uint32_t *issued=malloc((size_t)total*sizeof(*issued));CHECK(issued);
    unsigned count=0;
    for(unsigned frame=0;frame<frames;++frame){@autoreleasepool{
        const unsigned d=frame&1;
        CHECK(begin_ready(device[d])==RHI_OK);
        for(unsigned j=0;j<UPLOADS;++j){
            rhi_buffer_t h=0;unsigned value=frame*UPLOADS+j;
            rhi_result_t result=rhi_upload_buffer(device[d],&value,sizeof(value),&h);
            if(result!=RHI_OK){
                fprintf(stderr,"allocation refused after %u handles, status=%d\n",count,result);
                free(issued);rhi_shutdown(device[0]);rhi_shutdown(device[1]);return 2;
            }
            CHECK(h&&h!=fixed[0]&&h!=fixed[1]);
            issued[count++]=h;CHECK((h&RHI_HANDLE_SLOT_MASK)<256);
            used_slots[d][h&RHI_HANDLE_SLOT_MASK]=1;
            if(!first[d])first[d]=h;
            last[d]=h;
        }
        CHECK(rhi_end_frame(device[d])==RHI_OK);
    }}
    CHECK(count==total);
    qsort(issued,count,sizeof(*issued),compare_handles);
    for(unsigned i=1;i<count;++i)CHECK(issued[i]!=issued[i-1]);
    free(issued);
    for(unsigned i=0;i<2;++i){
        CHECK(draw_after_stress(device[i],device[1-i],pipe[i],target[i],first[i],fixed[1-i])==0);
        CHECK(draw_after_stress(device[i],device[1-i],pipe[i],target[i],last[i],fixed[1-i])==0);
        CHECK(rhi_destroy_buffer(device[i],fixed[i])==RHI_OK);
        CHECK(rhi_destroy_target(device[i],target[i])==RHI_OK);
        CHECK(rhi_destroy_pipeline(device[i],pipe[i])==RHI_OK);
    }
    rhi_shutdown(device[0]);rhi_shutdown(device[1]);
    unsigned used[2]={0};
    for(unsigned d=0;d<2;++d)for(unsigned i=0;i<256;++i)used[d]+=used_slots[d][i];
    printf("PASS %u unique native upload handles over %u frames, two devices, stale/foreign rejection, 4096 exact RGBA pixels; slots=%u/%u\n",count,frames,used[0],used[1]);
    return 0;
}}
