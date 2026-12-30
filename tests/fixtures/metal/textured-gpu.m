#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
int main(int argc, const char** argv) { @autoreleasepool {
 if(argc!=4)return 1; id<MTLDevice>d=MTLCreateSystemDefaultDevice(); NSError*e=nil;
 id<MTLLibrary>l=[d newLibraryWithURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]] error:&e];if(!l){NSLog(@"library %@",e);return 2;}
 MTLRenderPipelineDescriptor*p=[MTLRenderPipelineDescriptor new];p.vertexFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[2]]];p.fragmentFunction=[l newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];p.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;
 id<MTLRenderPipelineState>state=[d newRenderPipelineStateWithDescriptor:p error:&e];if(!state){NSLog(@"pipeline %@",e);return 3;}
 MTLTextureDescriptor*t=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:64 height:64 mipmapped:NO];t.usage=MTLTextureUsageRenderTarget;t.storageMode=MTLStorageModeShared;id<MTLTexture>tex=[d newTextureWithDescriptor:t];
 MTLTextureDescriptor*inDesc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:1 height:1 mipmapped:NO];inDesc.usage=MTLTextureUsageShaderRead;inDesc.storageMode=MTLStorageModeShared;id<MTLTexture>image=[d newTextureWithDescriptor:inDesc];unsigned char rgba[4]={240,96,128,255};[image replaceRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0 withBytes:rgba bytesPerRow:4];
 MTLSamplerDescriptor*samplerDesc=[MTLSamplerDescriptor new];id<MTLSamplerState>sampler=[d newSamplerStateWithDescriptor:samplerDesc];
 float coords[12]={-1,-1,0,1, 3,-1,0,1, -1,3,0,1};float tint[4]={1,0.5,1,1};id<MTLBuffer>pos=[d newBufferWithBytes:coords length:sizeof(coords) options:MTLResourceStorageModeShared];id<MTLBuffer>col=[d newBufferWithBytes:tint length:sizeof(tint) options:MTLResourceStorageModeShared];id<MTLCommandQueue>q=[d newCommandQueue];
 struct {unsigned handles[4];float ink[4];unsigned selection;unsigned padding[3];} payload={{1,2,3,4},{0.5,1,1,1},0,{0,0,0}};
 for(int pass=0;pass<2;pass++){
 MTLRenderPassDescriptor*r=[MTLRenderPassDescriptor renderPassDescriptor];r.colorAttachments[0].texture=tex;r.colorAttachments[0].loadAction=MTLLoadActionClear;r.colorAttachments[0].storeAction=MTLStoreActionStore;r.colorAttachments[0].clearColor=MTLClearColorMake(0,0,0,1);
 id<MTLCommandBuffer>cb=[q commandBuffer];id<MTLRenderCommandEncoder>enc=[cb renderCommandEncoderWithDescriptor:r];[enc setRenderPipelineState:state];
 unsigned sizes[2]={sizeof(coords),sizeof(tint)};payload.selection=pass;
 [enc setVertexBuffer:pos offset:0 atIndex:0];[enc setVertexBytes:sizes length:sizeof(sizes) atIndex:30];
 [enc setFragmentBuffer:col offset:0 atIndex:1];[enc setFragmentTexture:image atIndex:2];[enc setFragmentSamplerState:sampler atIndex:3];[enc setFragmentBytes:&payload length:sizeof(payload) atIndex:29];[enc setFragmentBytes:sizes length:sizeof(sizes) atIndex:30];[enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[enc endEncoding];[cb commit];[cb waitUntilCompleted];if(cb.status!=MTLCommandBufferStatusCompleted)return 4;
 unsigned char pixels[64*64*4];[tex getBytes:pixels bytesPerRow:64*4 fromRegion:MTLRegionMake2D(0,0,64,64) mipmapLevel:0];for(int i=0;i<64*64;i++){unsigned char*c=pixels+i*4;if(pass?(c[0]||c[1]||c[2]||c[3]):(c[0]!=120||c[1]!=48||c[2]!=128||c[3]!=255)){printf("pass %d pixel %d: %u %u %u %u\n",pass,i,c[0],c[1],c[2],c[3]);return 5;}}
 }printf("PASS 8192 exact RGBA pixels including out-of-bounds buffer index check\n");return 0;
 } }
