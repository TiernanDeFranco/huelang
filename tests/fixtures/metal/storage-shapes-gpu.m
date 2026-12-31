#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"shape line %d: %s\n",__LINE__,#x);return 1;}}while(0)
typedef struct{uint32_t buffer,index,lane,mode;} Draw;
typedef struct{uint32_t index,lane,mode;uint8_t color[4];} Case;
static int read_case(rhi_t*r,rhi_target_t target,const uint8_t*expected,unsigned ci){
    uint8_t px[16*16*4];rhi_target_readback_desc_t rd={px,sizeof(px),16*4};CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
    for(unsigned i=0;i<16*16;++i)if(memcmp(expected,px+i*4,4)){fprintf(stderr,"case %u pixel %u got %u,%u,%u,%u expected %u,%u,%u,%u\n",ci,i,px[4*i],px[4*i+1],px[4*i+2],px[4*i+3],expected[0],expected[1],expected[2],expected[3]);return 1;}return 0;
}
static int record(rhi_t*r,rhi_target_t target,rhi_pipeline_t pipe,const Draw*draw){
    const float clear[]={0,0,0,0};CHECK(rhi_begin_target(r,target,clear)==RHI_OK&&rhi_set_pipeline(r,pipe)==RHI_OK);
    CHECK(rhi_push_constants(r,draw,sizeof(*draw))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK);return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==8||argc==9);unsigned stride=(unsigned)atoi(argv[7]);BOOL force=argc==9;
    CHECK(stride==4||stride==16||stride==32||stride==64);
    NSData*d=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];NSData*n=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];CHECK(d&&n);
    id<MTLDevice>device=MTLCreateSystemDefaultDevice();CHECK(device&&device.argumentBuffersSupport==MTLArgumentBuffersTier2);
    printf("Metal device=%s Tier2=1 unified=%d\n",device.name.UTF8String,(int)device.hasUnifiedMemory);[device release];
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=force};rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    rhi_metal_shader_t v={.library=d.bytes,.library_size=d.length,.entry=argv[2],.draw_size=sizeof(Draw),.min_bytes={stride},.sizes_count=1,.sizes_slots={0},.bindless_library=n.bytes,.bindless_library_size=n.length,.bindless_entry=argv[5]};
    rhi_metal_shader_t f=v;f.entry=argv[3];f.bindless_entry=argv[6];rhi_auto_bind_t binding={0,0,RHI_RESOURCE_BUFFER};
    rhi_pipeline_desc_t pd={.vertex={.backend_data=&v,.backend_data_size=sizeof(v)},.fragment={.backend_data=&f,.backend_data_size=sizeof(f)},.auto_bind=&binding,.auto_bind_count=1,.push_size=sizeof(Draw)};
    rhi_pipeline_t pipe=0;CHECK(rhi_create_pipeline(r,&pd,&pipe)==RHI_OK&&rhi_metal_pipeline_binding_mode(r,pipe)==(force?0:1));
    uint32_t raw[33]={0},transient_raw[17]={0};float first[]={1,0,0,1},second[]={0,1,0,1},third[]={0,0,1,1};
    // One partial element is deliberately filled with nonzero bytes, yet
    // arrayLength must floor the actual byte extent to complete elements.
    size_t partial=stride==4?1:4;
    if(stride==4){raw[0]=255;raw[1]=128;raw[2]=0xFFFFFFFFu;transient_raw[0]=64;transient_raw[1]=0xFFFFFFFFu;}
    else{memcpy(raw,first,16);memcpy((char*)raw+stride,second,16);memcpy(transient_raw,third,16);
        if(stride>=32){memcpy((char*)raw+16,second,16);memcpy((char*)transient_raw+16,first,16);}
        if(stride==64){memcpy((char*)raw+48,third,16);memcpy((char*)transient_raw+48,second,16);}
        memset((char*)raw+stride*2,0xff,partial);memset((char*)transient_raw+stride,0xff,partial);}
    rhi_buffer_t persistent=0,shortbuf=0,high=0;rhi_buffer_desc_t bd={stride*2+partial,raw};CHECK(rhi_create_buffer(r,&bd,&persistent)==RHI_OK);
    bd=(rhi_buffer_desc_t){stride-1,raw};CHECK(rhi_create_buffer(r,&bd,&shortbuf)==RHI_OK);
    CHECK((persistent&RHI_HANDLE_SLOT_MASK)==0);
    Case cases[]={
       {0,0,0,{255,0,0,255}},{1,0,0,{0,255,0,255}},{2,0,0,{0,0,0,0}},{UINT32_MAX,0,0,{0,0,0,0}},
       {0x80000000u,0,0,{0,0,0,0}},{0,0,1,{128,0,0,255}},
       {0,1,0,{0,255,0,255}},{0,4,0,{0,0,0,0}},{0,UINT32_MAX,0,{0,0,0,0}},
       {0,0,0,{0,0,255,255}},{1,0,0,{0,0,0,0}},{UINT32_MAX,0,0,{0,0,0,0}},
       {0,0,1,{64,0,0,255}},{0,1,0,{255,0,0,255}},{0,4,0,{0,0,0,0}},
    };
    // For scalar and vec3 source, alpha is explicitly one and lane is ignored.
    if(stride==4){for(unsigned i=0;i<sizeof(cases)/sizeof(cases[0]);++i)cases[i].color[3]=255;memcpy(cases[1].color,(uint8_t[]){128,0,0,255},4);memcpy(cases[6].color,(uint8_t[]){255,0,0,255},4);memcpy(cases[7].color,cases[6].color,4);memcpy(cases[8].color,cases[6].color,4);memcpy(cases[9].color,(uint8_t[]){64,0,0,255},4);memcpy(cases[13].color,cases[9].color,4);memcpy(cases[14].color,cases[9].color,4);}
    if(stride==16){for(unsigned i=0;i<sizeof(cases)/sizeof(cases[0]);++i)cases[i].color[3]=255;memcpy(cases[6].color,cases[0].color,4);memcpy(cases[7].color,cases[0].color,4);memcpy(cases[8].color,cases[0].color,4);memcpy(cases[13].color,cases[9].color,4);memcpy(cases[14].color,cases[9].color,4);}
    enum{COUNT=sizeof(cases)/sizeof(cases[0])};rhi_target_t target[COUNT];rhi_texture_t unused;rhi_target_desc_t td={16,16,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
    for(unsigned i=0;i<COUNT;++i)CHECK(rhi_create_target(r,&td,&target[i],&unused)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    uint32_t dummy=0;const float clear[]={0,0,0,0};
    // First draw before high slot allocation forces the native heap to be live.
    for(unsigned i=0;i<9;++i){Draw draw={persistent,cases[i].index,cases[i].lane,cases[i].mode};CHECK(!record(r,target[i],pipe,&draw));}
    for(unsigned i=0;i<255;++i){rhi_buffer_t unused_buffer;CHECK(rhi_upload_buffer(r,&dummy,sizeof(dummy),&unused_buffer)==RHI_OK);}
    CHECK(rhi_upload_buffer(r,transient_raw,stride+partial,&high)==RHI_OK&&(high&RHI_HANDLE_SLOT_MASK)==511);
    // Directly exercise the upper descriptor limit using the shorter upload
    // after previous draw initialized GPU-visible tables.
    for(unsigned i=9;i<COUNT;++i){Draw draw={high,cases[i].index,cases[i].lane,cases[i].mode};CHECK(!record(r,target[i],pipe,&draw));}
    CHECK(rhi_end_frame(r)==RHI_OK);
    for(unsigned i=0;i<COUNT;++i)CHECK(!read_case(r,target[i],cases[i].color,i));
    CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,target[0],clear)==RHI_OK&&rhi_set_pipeline(r,pipe)==RHI_OK);
    Draw draw={high,0,0,0};CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
    draw.buffer=shortbuf;CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_ARGUMENT);
    draw.buffer=persistent;CHECK(rhi_push_constants(r,&draw,sizeof(draw))==RHI_OK&&rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(!read_case(r,target[0],cases[0].color,COUNT));
    rhi_shutdown(r);printf("PASS stride=%u %u exact RGBA pixels, persistent slot0, transient slot511, partial length and stale refusal, mode=%s\n",stride,(COUNT+1)*256,force?"direct":"native");return 0;
}}
