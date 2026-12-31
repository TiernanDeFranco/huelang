/* Only setup/readback/reporting of large CPU arrays. All timed rendering,
   pipeline creation, draws and record updates are ordinary Hue std::render. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <inttypes.h>
#include "../../../std/src/render/native/rhi_metal.h"

extern int32_t hue_render_create_float_buffer(void *,const float *,uint64_t,uint32_t *);
extern int32_t hue_render_target_readback(void *,uint32_t,uint8_t *,uint64_t,uint32_t);

uint32_t bench_mode(void){
    const char*s=getenv("HUE_BENCH_MODE");
    if(!s||!strcmp(s,"static"))return 0;
    if(!strcmp(s,"dynamic"))return 1;
    if(!strcmp(s,"texture"))return 2;
    return 99;
}
uint32_t bench_force(void){
    const char*s=getenv("HUE_BENCH_FORCE");return s&&!strcmp(s,"1");
}
int32_t bench_records(void*d,uint32_t*out){
    float records[10000*4];
    for(uint32_t i=0;i<10000;i++){
        records[4*i]=(float)(160+(i%100)*16);
        records[4*i+1]=(float)(40+(i/100)*10);
        records[4*i+2]=12.0f;records[4*i+3]=8.0f;
    }
    return hue_render_create_float_buffer(d,records,10000*4,out);
}
void bench_changed(uint32_t odd,uint8_t*out){
    const float record[]={odd?161.0f:160.0f,40.0f,12.0f,8.0f};
    memcpy(out,record,sizeof(record));
}
static uint8_t pixels[1920*1080*4];
int32_t bench_readback(void*d,uint32_t target){
    return hue_render_target_readback(d,target,pixels,sizeof(pixels),1920*4);
}
int32_t bench_capture(uint32_t changed){
    FILE*f=fopen(changed?"changed.rgba":"static.rgba","wb");
    if(!f)return 1;
    size_t n=fwrite(pixels,1,sizeof(pixels),f);int status=fclose(f);
    return n==sizeof(pixels)&&status==0?0:1;
}
uint64_t bench_exact_gpu(void*d){return rhi_metal_last_gpu_ns(d);}
int32_t bench_actual_native(void*d,uint32_t pipe){return rhi_metal_pipeline_binding_mode(d,pipe);}
void bench_header(uint32_t mode,uint32_t force,uint32_t tier2,uint32_t native_words,uint32_t frames,int32_t native){
    printf("meta,%u,%u,%u,%u,%u,%d\n",mode,force,tier2,native_words,frames,native);
    puts("frame,cpu_ns,gpu_ns,readback_ns,draws,triangles,uploaded_bytes");
}
void bench_sample(uint32_t frame,uint64_t cpu,uint64_t gpu,uint64_t readback,uint64_t draws,uint64_t triangles,uint64_t upload){
    printf("%u,%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 "\n",
           frame,cpu,gpu,readback,draws,triangles,upload);
}
void bench_end(void*d){
    uint64_t direct=0,ordered=0;
    rhi_metal_update_bytes(d,&direct,&ordered);
    printf("updates,%" PRIu64 ",%" PRIu64 "\n",direct,ordered);
}
