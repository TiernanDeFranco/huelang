#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <math.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"texture load line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static int pixels(rhi_t*r,rhi_target_t target,const uint8_t expected[4],int tolerance){
 uint8_t p[4*4*4];rhi_target_readback_desc_t rd={p,sizeof p,16};
 CHECK(rhi_target_readback(r,target,&rd)==RHI_OK);
 for(unsigned i=0;i<sizeof p;i++)if(abs((int)p[i]-expected[i%4])>tolerance){fprintf(stderr,"pixel %u channel %u saw %u expected %u\n",i/4,i%4,p[i],expected[i%4]);return 1;}return 0;
}
static int submit(rhi_t*r,rhi_target_t t,rhi_pipeline_t p,const void*push,size_t size){
 const float clear[]={1,0,1,1};CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK);
 CHECK(rhi_set_pipeline(r,p)==RHI_OK&&rhi_push_constants(r,push,size)==RHI_OK);
 CHECK(rhi_draw(r,3,0)==RHI_OK&&rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);return 0;
}
int main(int argc,const char**argv){@autoreleasepool{
 CHECK(argc==9||argc==10);
 bool bounds=strcmp(argv[7],"bounds")==0;bool force=strcmp(argv[8],"direct")==0;
 NSData*direct=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
 NSData*native=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[4]]];
 CHECK(direct&&native);
 rhi_device_desc_t d={.backend=rhi_metal_backend(),.force_bindful_fallback=force};
 rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK);CHECK(rhi_is_bindless(r)==!force);
 struct {uint32_t tex,x,y,level,mode;} draw={0};
 // layout scalar alignment gives 20 bytes for bounds; exact present has 4 bytes.
 uint32_t size=bounds?sizeof draw:4;
 rhi_metal_shader_t v={.library=direct.bytes,.library_size=direct.length,.entry=argv[2],.draw_size=size,.bindless_library=native.bytes,.bindless_library_size=native.length,.bindless_entry=argv[5]};
 rhi_metal_shader_t f=v;f.entry=argv[3];f.bindless_entry=argv[6];
 rhi_auto_bind_t binding={0,0,RHI_RESOURCE_TEXTURE};
 rhi_pipeline_desc_t desc={.vertex={.backend_data=&v,.backend_data_size=sizeof v},.fragment={.backend_data=&f,.backend_data_size=sizeof f},.auto_bind=&binding,.auto_bind_count=1,.push_size=size};
 rhi_pipeline_t p=0;CHECK(rhi_create_pipeline(r,&desc,&p)==RHI_OK);CHECK(rhi_metal_pipeline_binding_mode(r,p)==!force);
 rhi_target_t t=0;rhi_texture_t unused=0;rhi_target_desc_t td={4,4,0,RHI_TARGET_FORMAT_RGBA8_UNORM};
 CHECK(rhi_create_target(r,&td,&t,&unused)==RHI_OK);
 const uint8_t red[]={255,0,0,255},green[]={0,255,0,255},blue[]={0,0,255,255},zero[]={0,0,0,0};
 uint8_t data[84];for(int i=0;i<21;i++)memcpy(data+4*i,i<16?red:i<20?green:blue,4);
 if(!bounds){
  const uint8_t shades[4][4]={{255,0,0,255},{0,255,0,255},{0,0,255,255},{128,64,32,255}};
  for(unsigned y=0;y<4;y++)for(unsigned x=0;x<4;x++)memcpy(data+4*(y*4+x),shades[(y/2)*2+x/2],4);
 }
 rhi_texture_t first=0,other=0;CHECK(rhi_create_texture_chain(r,4,4,RHI_TEXTURE_RGBA8_UNORM,3,data,sizeof data,&first)==RHI_OK);
 rhi_texture_t pad[254];rhi_texture_desc_t one={1,1,blue};
 // Fill the independent texture heap to the last public descriptor.

 unsigned n=0;while(n<254){CHECK(rhi_create_texture(r,&one,&pad[n])==RHI_OK);n++;}
 CHECK(rhi_create_texture(r,&one,&other)==RHI_OK);
 CHECK((first&RHI_HANDLE_SLOT_MASK)==0&&(other&RHI_HANDLE_SLOT_MASK)==255);
 for(unsigned i=0;i<n;i++)CHECK(rhi_destroy_texture(r,pad[i])==RHI_OK);
 draw.tex=first;
 if(!bounds){
   uint8_t aces[4]={0,0,0,255};
   aces[0]=(uint8_t)lroundf(255.0f*(2.51f+0.03f)/(2.43f+0.59f+0.14f));
   CHECK(submit(r,t,p,&draw,size)==0);
   uint8_t image[64];rhi_target_readback_desc_t rb={image,sizeof image,16};
   CHECK(rhi_target_readback(r,t,&rb)==RHI_OK);
   for(unsigned y=0;y<4;y++)for(unsigned x=0;x<4;x++){
    // Source textureLoad and fullscreen vertex orientation: preserve the
    // physical top-left pixel layout, not just a uniform-color witness.
    for(unsigned c=0;c<3;c++){
     float v=data[4*(y*4+x)+c]/255.0f;
     int expected=(int)lroundf(255.0f*fminf(1,fmaxf(0,(v*(2.51f*v+0.03f))/(v*(2.43f*v+0.59f)+0.14f))));
     if(abs(image[4*(y*4+x)+c]-expected)>1){fprintf(stderr,"present pixel %u,%u channel %u got %u expected %d\n",x,y,c,image[4*(y*4+x)+c],expected);return 1;}
    }
    CHECK(image[4*(y*4+x)+3]==255);
   }
   draw.tex=other;aces[2]=aces[0];aces[0]=0;
   CHECK(submit(r,t,p,&draw,size)==0&&pixels(r,t,aces,1)==0);
 }else{
   struct {uint32_t x,y,mip,mode;const uint8_t *color;} cases[]={
    {0,0,0,0,red},{3,3,0,0,red},{4,0,0,0,zero},{0,4,0,0,zero},{UINT32_MAX,0,0,0,zero},
    {0,0,1,0,green},{1,1,1,0,green},{2,1,1,0,zero},{0,0,2,0,blue},{0,0,3,0,zero},{0,0,UINT32_MAX,0,zero},
    {UINT32_MAX,0,0,1,zero},{0,UINT32_MAX,0,1,zero},{0,0,UINT32_MAX,1,zero},{0,0,0,1,red},{0,0,2,1,blue},
    {0,0,0,3,red}
   };
   for(unsigned i=0;i<sizeof cases/sizeof cases[0];i++){
    draw.x=cases[i].x;draw.y=cases[i].y;draw.level=cases[i].mip;draw.mode=cases[i].mode;
    CHECK(submit(r,t,p,&draw,size)==0&&pixels(r,t,cases[i].color,0)==0);
   }
   const uint8_t dimension[]={128,128,0,255};draw.mode=2;CHECK(submit(r,t,p,&draw,size)==0&&pixels(r,t,dimension,1)==0);
   draw.tex=other;draw.mode=0;draw.x=draw.y=draw.level=0;CHECK(submit(r,t,p,&draw,size)==0&&pixels(r,t,blue,0)==0);
 }
 const float clear[]={0,0,0,0};draw.tex=first;draw.mode=0;draw.x=draw.y=draw.level=0;
 CHECK(rhi_draw(r,3,0)!=RHI_OK);CHECK(submit(r,t,p,&draw,size)==0);
 CHECK(rhi_destroy_texture(r,first)==RHI_OK);
 CHECK(rhi_begin_frame(r)==RHI_OK&&rhi_begin_target(r,t,clear)==RHI_OK&&rhi_set_pipeline(r,p)==RHI_OK);
 CHECK(rhi_push_constants(r,&draw,size)==RHI_OK&&rhi_draw(r,3,0)==RHI_ERROR_INVALID_HANDLE);
 CHECK(rhi_end_target(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
 printf("PASS %s mode=%s exact/tolerance pixel checks; stale handle refused; slots=%u,%u\n",bounds?"bounds":"original present",force?"direct":"native",first&RHI_HANDLE_SLOT_MASK,other&RHI_HANDLE_SLOT_MASK);
 rhi_shutdown(r);return 0;
}}
