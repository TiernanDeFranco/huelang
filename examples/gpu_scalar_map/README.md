# Typed scalar GPU maps

The same public generic map calls work for supported scalar element types.
The compiler derives the shader storage layout from the exact ordinary
function signature `(T, u32) -> T`; `T` is `u32`, `i32`, or (on the
strict native Metal profile) `f32`. The index remains `u32`. For example:

```hue
use std::gpu;

fn signed_step(value:i32,index:u32)->i32 {
    if value<2147483647 {return value+1;}
    value
}

@fn main()->i32 {
    let mut status:i32=0;
    let kernel=#gpu::prepare_fn[signed_step,7,4,&mut status];
    if kernel.is_null(){return status;}
    let input:[i32;4]=[-4,0,8,2147483647];
    let mut output:[i32;4]=[0,0,0,0];
    status=gpu::map(kernel,&input,&mut output);
    gpu::close(kernel);
    status
}
```

`gpu::map<T:Copy>` requires the same supported concrete scalar type for both
slices, and independently proved disjoint full extents. It rejects
unsupported types during verification. The prepared owning handle remains
opaque (not a generic resource-owner wrapper), and holds the compiler-derived
element kind. Passing valid but differently typed slices returns
`invalid_argument()` before dispatch or any output writes. Length and capacity
errors also refuse before writes. Exact kind provenance is established by the
compiler-owned artifact route; direct calls to the internal byte preparation
adapter are rejected. Old authored HueSL fixed-map preparation remains the
u32 profile.

Integer arithmetic and conversions need the ordinary all-input verified
proof; the explicit wrapping/bit operations remain unsigned as in ordinary
Hue. The initial f32 Metal path permits finite literals, comparison,
negation, and add/subtract/multiply, without requesting fast math or fused
contraction. GPU floating execution is backend-specific: this is not a
cross-device bitwise guarantee for NaN payloads, rounding or denormals.
Vulkan f32 arithmetic, division, larger integers, floating conversions,
vectors, generic kernel declarations, mutable locals, loops and arbitrary
resident storage remain separate unsupported profiles. No CPU fallback is
selected.

The native example compares each result with its independently callable Hue
function, checks boundary values, partial workgroup tails, repeated dispatch,
qualified function resolution and type-mismatch sentinel output. It also
checks native Metal non-contraction with exact binary32 inputs and a +0 bit
oracle: (1+2^-23)(1-2^-23)-1 yields +0 with separate rounding, but
0xa8800000 (-2^-46) if wrongly fused. Build using
the same native backend/provider prerequisites as `examples/gpu_typed_map`.
