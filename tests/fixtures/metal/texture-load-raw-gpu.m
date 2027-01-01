#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"raw texture load line %d: %s\n",__LINE__,#x);return 1;}}while(0)
int main(int argc,const char**argv){@autoreleasepool{
 CHECK(argc==4);id<MTLDevice>d=MTLCreateSystemDefaultDevice();CHECK(d&&d.argumentBuffersSupport==MTLArgumentBuffersTier2);
 NSError*err=nil;NSData*data=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];CHECK(data);
 dispatch_data_t dispatchData=dispatch_data_create(data.bytes,data.length,dispatch_get_main_queue(),DISPATCH_DATA_DESTRUCTOR_DEFAULT);
 id<MTLLibrary>lib=[d newLibraryWithData:dispatchData error:&err];CHECK(lib);
 id<MTLFunction>v=[lib newFunctionWithName:[NSString stringWithUTF8String:argv[2]]],f=[lib newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];CHECK(v&&f);
 MTLRenderPipelineDescriptor*pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=v;pd.fragmentFunction=f;pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
 id<MTLRenderPipelineState>p=[d newRenderPipelineStateWithDescriptor:pd error:&err];if(!p)fprintf(stderr,"%s\n",err.localizedDescription.UTF8String);CHECK(p);
 MTLTextureDescriptor*td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:1 height:1 mipmapped:NO];td.storageMode=MTLStorageModeShared;td.usage=MTLTextureUsageShaderRead;
 id<MTLTexture>red=[d newTextureWithDescriptor:td],blue=[d newTextureWithDescriptor:td];CHECK(red&&blue);
 uint8_t rp[]={255,0,0,255},bp[]={0,0,255,255};
 [red replaceRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0 withBytes:rp bytesPerRow:4];
 [blue replaceRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0 withBytes:bp bytesPerRow:4];
 td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:4 height:4 mipmapped:NO];td.storageMode=MTLStorageModeShared;td.usage=MTLTextureUsageRenderTarget;
 id<MTLTexture>target=[d newTextureWithDescriptor:td];CHECK(target);
 id<MTLBuffer>heap=[d newBufferWithLength:256*sizeof(uint64_t) options:MTLResourceStorageModeShared];CHECK(heap);
 MTLResourceID rid=red.gpuResourceID,bid=blue.gpuResourceID;CHECK(sizeof rid==8);
 for(unsigned i=0;i<256;i++)memcpy((uint8_t*)heap.contents+8*i,&rid,8);
 memcpy((uint8_t*)heap.contents+8*255,&bid,8);
 id<MTLCommandQueue>q=[d newCommandQueue];CHECK(q);
 struct {uint32_t slot,x,y,mip,mode;uint8_t expected[4];} cases[]={
  {0,0,0,0,0,{255,0,0,255}},{255,0,0,0,0,{0,0,255,255}},
  {256,0,0,0,0,{0,0,0,0}},{4095,0,0,0,0,{0,0,0,0}},
  {256,0,0,0,2,{0,0,0,255}},{4095,0,0,0,2,{0,0,0,255}},
  {255,1,0,0,0,{0,0,0,0}},{255,0,0,1,0,{0,0,0,0}},
  {255,UINT32_MAX,0,0,1,{0,0,0,0}}
 };
 for(unsigned i=0;i<sizeof cases/sizeof cases[0];i++){
  MTLRenderPassDescriptor*pass=[MTLRenderPassDescriptor renderPassDescriptor];
  pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(1,0,1,1);
  id<MTLCommandBuffer>cb=[q commandBuffer];id<MTLRenderCommandEncoder>enc=[cb renderCommandEncoderWithDescriptor:pass];
  [enc setRenderPipelineState:p];[enc setFragmentBuffer:heap offset:0 atIndex:1];[enc setFragmentBytes:&cases[i] length:20 atIndex:29];
  [enc useResource:red usage:MTLResourceUsageRead stages:MTLRenderStageFragment];[enc useResource:blue usage:MTLResourceUsageRead stages:MTLRenderStageFragment];
  [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];[cb commit];[cb waitUntilCompleted];
  CHECK(cb.status==MTLCommandBufferStatusCompleted);
  uint8_t pixels[64];[target getBytes:pixels bytesPerRow:16 fromRegion:MTLRegionMake2D(0,0,4,4) mipmapLevel:0];
  for(unsigned j=0;j<16;j++)if(memcmp(pixels+j*4,cases[i].expected,4)){fprintf(stderr,"case %u slot %u pixel %u got %u,%u,%u,%u\n",i,cases[i].slot,j,pixels[j*4],pixels[j*4+1],pixels[j*4+2],pixels[j*4+3]);return 1;}
 }
 printf("PASS raw Tier2 144 exact pixels including physical slots 0/255, invalid descriptors 256/4095 read zero, invalid coordinates/mips\n");
 [q release];[heap release];[target release];[red release];[blue release];[p release];[pd release];[v release];[f release];[lib release];[d release];return 0;
}}
