# Ordinary Hue functions on the GPU

On a supported native Metal or Vulkan target:

```hue
use std::gpu;

fn square(value:u32,index:u32)->u32 {
    value.wrapping_mul(value)
}

@fn main()->i32 {
    let mut status:i32=0;
    let kernel=#gpu::prepare_fn[square,4,&mut status];
    if kernel.is_null(){return status;}
    let input:[u32;4]=[2,3,4,5];
    let mut output:[u32;4]=[0,0,0,0];
    status=gpu::map(kernel,&input,&mut output);
    gpu::close(kernel);
    status
}
```

The compiler selects the exact ordinary function, verifies it for all inputs
and lowers the checked Hue IR to a native GPU artifact during the build.
There is no shader source to maintain, runtime compiler, graphics pipeline,
window, or silent CPU fallback. The function remains independently callable
on the CPU. A qualified function path is supported. The optional four-argument
form `#gpu::prepare_fn[function,7,capacity,&mut status]` selects a literal
workgroup width from 1 to 256 (default 64).

This is the first scalar map subset: immutable u32 locals and parameters,
literal/bit and wrapping arithmetic, bounded returning branches using u32
comparisons, and checked arithmetic only when proven for every input. For
example, `if value<4294967295 {return value+1;} value` handles the maximum
without wrapping. Calls, pointer/reference types, unsigned arithmetic without
proof, contracts, host effects, mutable locals, loops, generic functions,
and arbitrary GPU storage are rejected, not run on the CPU. D3D12 typed Hue
kernel compilation is not yet supported. Existing HueSL `#gpu::prepare`
remains available for supported native backends.

The prepared handle owns its GPU device/buffers; reuse it and close once.
GPU map calls include transfer and synchronization and may be slower than
a CPU loop for small or simple host-resident workloads.

`hue build examples/gpu_typed_map/main.hue --backend c` uses the native
target's usual GPU SDK/provider, then runs without source or a shader compiler.
