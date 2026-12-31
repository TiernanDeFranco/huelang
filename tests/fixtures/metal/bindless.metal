#include <metal_stdlib>
using namespace metal;

// Naga MSL binding-array wrapper and canonical HueSL heap capacities.
// This native witness is deliberately not advertised as emitted HueSL.
template<typename T> struct NagaArgumentBufferWrapper { T inner; };
struct Draw { uint position_handle,tint_handle,texture_handle,sampler_handle; float4 ink; uint selection; };
vertex float4 hue_bindless_vertex(uint v [[vertex_id]],
    const device NagaArgumentBufferWrapper<const device float4*>* buffers [[buffer(0)]],
    constant Draw& draw [[buffer(29)]],
    constant uint* sizes [[buffer(30)]]) {
    uint i=draw.position_handle&0xfff;
    return i<512 && v<sizes[i]/16?buffers[i].inner[v]:float4(0);
}
fragment float4 hue_bindless_fragment(
    const device NagaArgumentBufferWrapper<const device float4*>* buffers [[buffer(0)]],
    const device NagaArgumentBufferWrapper<texture2d<float>>* textures [[buffer(1)]],
    const device NagaArgumentBufferWrapper<sampler>* samplers [[buffer(2)]],
    constant Draw& draw [[buffer(29)]],
    constant uint* sizes [[buffer(30)]]) {
    uint b=draw.tint_handle&0xfff,t=draw.texture_handle&0xfff,s=draw.sampler_handle&0xfff;
    if(b>=512||t>=256||s>=128||draw.selection>=sizes[b]/16)return float4(0);
    return textures[t].inner.sample(samplers[s].inner,float2(0.5))*buffers[b].inner[draw.selection]*draw.ink;
}
