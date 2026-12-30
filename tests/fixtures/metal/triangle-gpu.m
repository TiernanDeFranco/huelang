#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
int main(int argc, const char** argv) { @autoreleasepool {
 if(argc!=4)return 1; id<MTLDevice>d=MTLCreateSystemDefaultDevice(); NSError*e=nil;
 id<MTLLibrary>l=[d newLibraryWithURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]] error:&e];if(!l){NSLog(@"library %@",e);return 2;}
 MTLRenderPipelineDescriptor*p=[MTLRenderPipelineDescriptor new];p.vertexFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[2]]];p.fragmentFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
 id<MTLRenderPipelineState>state=[d newRenderPipelineStateWithDescriptor:p error:&e];if(!state){NSLog(@"pipeline %@",e);return 3;}
 MTLTextureDescriptor*t=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:64 height:64 mipmapped:NO];t.usage=MTLTextureUsageRenderTarget;t.storageMode=MTLStorageModeShared;id<MTLTexture>tex=[d newTextureWithDescriptor:t];
 MTLRenderPassDescriptor*r=[MTLRenderPassDescriptor renderPassDescriptor];r.colorAttachments[0].texture=tex;r.colorAttachments[0].loadAction=MTLLoadActionClear;r.colorAttachments[0].storeAction=MTLStoreActionStore;r.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,1);
 id<MTLCommandQueue>q=[d newCommandQueue];id<MTLCommandBuffer>cb=[q commandBuffer];id<MTLRenderCommandEncoder>enc=[cb renderCommandEncoderWithDescriptor:r];[enc setRenderPipelineState:state];float ink[4]={1,0.25,0.5,1};[enc setFragmentBytes:ink length:sizeof(ink) atIndex:29];[enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];[cb commit];[cb waitUntilCompleted];if(cb.status!=MTLCommandBufferStatusCompleted)return 4;
 unsigned char pixels[64*64*4];[tex getBytes:pixels bytesPerRow:64*4 fromRegion:MTLRegionMake2D(0,0,64,64) mipmapLevel:0];for(int i=0;i<64*64;i++){unsigned char*c=pixels+i*4;if(c[0]!=255||c[1]!=64||c[2]!=128||c[3]!=255){printf("pixel %d: %u %u %u %u\n",i,c[0],c[1],c[2],c[3]);return 5;}}printf("PASS native HueSL offline Metal: 4096 exact RGBA pixels\n");return 0;
 } }
