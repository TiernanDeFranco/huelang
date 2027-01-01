#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"mixed raw texture/storage/grad line %d: %s\n",__LINE__,#x);return 1;}}while(0)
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
 float full=1.0,half=0.5;
 id<MTLBuffer>one=[d newBufferWithBytes:&full length:4 options:MTLResourceStorageModeShared],two=[d newBufferWithBytes:&half length:4 options:MTLResourceStorageModeShared];
 id<MTLBuffer>buffers=[d newBufferWithLength:512*8 options:MTLResourceStorageModeShared],sizes=[d newBufferWithLength:512*4 options:MTLResourceStorageModeShared];
 id<MTLBuffer>samplers=[d newBufferWithLength:128*8 options:MTLResourceStorageModeShared];CHECK(one&&two&&buffers&&sizes&&samplers);
 MTLSamplerDescriptor*sd=[MTLSamplerDescriptor new];sd.supportArgumentBuffers=YES;
 id<MTLSamplerState>sampler=[d newSamplerStateWithDescriptor:sd];CHECK(sampler);
 MTLResourceID sid=sampler.gpuResourceID;
 for(unsigned i=0;i<512;i++){((uint64_t*)buffers.contents)[i]=one.gpuAddress;((uint32_t*)sizes.contents)[i]=4;}
 ((uint64_t*)buffers.contents)[511]=two.gpuAddress;
 for(unsigned i=0;i<128;i++)memcpy((uint8_t*)samplers.contents+i*8,&sid,8);
 struct {uint32_t buffer,slot,sampler,index,x,y,mip,mode;uint8_t expected[4];} cases[]={
  {0,0,0,0,0,0,0,0,{255,0,0,255}},
  {511,255,127,0,0,0,0,1,{0,0,128,255}},
  {0,255,127,0,0,0,0,1,{0,0,255,255}},
  {512,255,127,0,0,0,0,1,{0,0,0,255}},
  {4095,255,127,0,0,0,0,1,{0,0,0,255}},
  {511,255,127,1,0,0,0,1,{0,0,0,255}},
  {0,256,127,0,0,0,0,0,{0,0,0,0}},
  {0,4095,127,0,0,0,0,1,{0,0,0,0}},
  {0,255,128,0,0,0,0,1,{0,0,0,0}},
  {0,255,4095,0,0,0,0,1,{0,0,0,0}},
  {0,255,127,0,1,0,0,0,{0,0,0,0}},
  {0,255,127,0,0,0,1,0,{0,0,0,0}},
  {0,256,127,0,0,0,0,2,{0,0,255,255}}
 };
 for(unsigned i=0;i<sizeof cases/sizeof cases[0];i++){
  MTLRenderPassDescriptor*pass=[MTLRenderPassDescriptor renderPassDescriptor];
  pass.colorAttachments[0].texture=target;pass.colorAttachments[0].loadAction=MTLLoadActionClear;pass.colorAttachments[0].storeAction=MTLStoreActionStore;pass.colorAttachments[0].clearColor=MTLClearColorMake(1,0,1,1);
  id<MTLCommandBuffer>cb=[q commandBuffer];id<MTLRenderCommandEncoder>enc=[cb renderCommandEncoderWithDescriptor:pass];
  [enc setRenderPipelineState:p];[enc setFragmentBuffer:buffers offset:0 atIndex:0];[enc setFragmentBuffer:heap offset:0 atIndex:1];[enc setFragmentBuffer:samplers offset:0 atIndex:2];[enc setFragmentBuffer:sizes offset:0 atIndex:30];[enc setFragmentBytes:&cases[i] length:32 atIndex:29];
  [enc useResource:one usage:MTLResourceUsageRead stages:MTLRenderStageFragment];[enc useResource:two usage:MTLResourceUsageRead stages:MTLRenderStageFragment];
  [enc useResource:red usage:MTLResourceUsageRead stages:MTLRenderStageFragment];[enc useResource:blue usage:MTLResourceUsageRead stages:MTLRenderStageFragment];
  [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];[cb commit];[cb waitUntilCompleted];
  CHECK(cb.status==MTLCommandBufferStatusCompleted);
  uint8_t pixels[64];[target getBytes:pixels bytesPerRow:16 fromRegion:MTLRegionMake2D(0,0,4,4) mipmapLevel:0];
  for(unsigned j=0;j<16;j++)if(memcmp(pixels+j*4,cases[i].expected,4)){fprintf(stderr,"case %u slot %u pixel %u got %u,%u,%u,%u\n",i,cases[i].slot,j,pixels[j*4],pixels[j*4+1],pixels[j*4+2],pixels[j*4+3]);return 1;}
 }
 printf("PASS raw Tier2 mixed storage, texture and sampler: 208 exact pixels including slot boundaries, invalid descriptors and element/mip/coordinates read zero\n");
 [sd release];[sampler release];[one release];[two release];[buffers release];[sizes release];[samplers release];[q release];[heap release];[target release];[red release];[blue release];[p release];[pd release];[v release];[f release];[lib release];[d release];return 0;
}}
