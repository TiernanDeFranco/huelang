# GPU-only element maps

The hosted native target chooses the matching compiled HueSL backend. This
example exercises the standard square kernel and a user-authored kernel
without a window, graphics pipeline, color target, frame or CPU substitute.

```hue
use std::gpu;
use std::gpu::kernels::square;
@fn main()->i32 {
    let mut status:i32=0;
    let k=#gpu::prepare[square,4,&mut status];
    if k.is_null(){return status;}
    let input:[u32;4]=[2,3,4,5];
    let mut output:[u32;4]=[0,0,0,0];
    status=gpu::map(k,&input,&mut output);
    gpu::close(k);
    status
}
```

Build with `hue build examples/gpu_map` on a configured native target (the same
Vulkan/D3D12/Metal SDK/provider prerequisites as std::render). Explicit
`--shader-backend vulkan|d3d12|metal` remains available on matching platforms.
No fallback CPU implementation is selected. Device unavailability returns
a native status. Each prepared kernel owns one actual offscreen device;
reuse it for multiple maps. The map accepts u32 input/output only, equal
length, with a fixed maximum capacity. Values transfer to the GPU; successful
return guarantees readback and completion before caller uses output.
Cross-element reductions, scan/sort/compact, arbitrary typed resident storage,
matrix multiply and multi-kernel shared-device command submission are not
implemented by this profile. They require actual resident compute/transfer
support and Metal parity, not hidden CPU substitutes.
