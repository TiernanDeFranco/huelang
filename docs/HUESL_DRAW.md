# Typed HueSL draw data

Each `@draw` declaration contributes one field to a generated Hue `Draw` record.
The compiler builds an in-memory module during import, before checking callers.
Both `Draw` and the GPU layout come from those declarations. No companion
source file or runtime reflection pass is needed. The module also exports
`pack`, which returns a fixed array of 32-bit words for `render::push_constants`.

```wgsl
@draw var<storage, read> vertices: array<Vertex>;
@draw var image: texture_2d<f32>;
@draw var filtering: sampler;
@draw var mvp: mat4x4f;
```

The importing Hue module can construct the payload without writing offsets or
descriptor slots.

```hue
use pkg::shaders::quad;
use std::math::mul_mat4;
use std::render;

let draw = quad::Draw {
    vertices: quad::buffer(vertex_buffer),
    image: quad::texture(albedo),
    filtering: quad::sampler(linear_sampler),
    mvp: mul_mat4(view_projection, model),
};
let packed = quad::pack(draw);
status = render::push_constants(device, &packed);
```

`buffer`, `texture` and `sampler` return distinct shared types from
`std::render::bindings`. A texture cannot initialize a buffer field. The
underlying field remains one `u32`, so `pack` has no runtime allocation or
conversion. The same typed texture handle can be passed to Draw records from
different shader modules.

| HueSL value | Hue field type | Bytes | Alignment |
|---|---|---:|---:|
| `u32`, `f32` | Same scalar | 4 | 4 |
| `vec2f` | `std::math::Vec2` | 8 | 8 |
| `vec3f` | `std::math::Vec3` | 12 | 16 |
| `vec4f` | `std::math::Vec4` | 16 | 16 |
| `mat3x3f` | `std::math::Mat3` | 48 | 16 |
| `mat4x4f` | `std::math::Mat4` | 64 | 16 |

The packed prefix contains resources in declaration order. Values follow in
their own declaration order with WGSL alignment. Three handles plus a Mat4
use 80 bytes, including one zero padding word before the matrix. The compiler
emits the row-to-column field order and pads each Mat3 column to 16 bytes.
The maximum is 128 bytes including trailing padding. Repack when values change.
Use `std::math::transform` or its `std::render::transform` re-export to build
the matrices. [The transform example](../examples/render_transforms/src/main.hue)
compares TRS with ordinary matrix multiplication and checks camera round trips.

The generated program still exports `bindings` and `draw_size` for custom
backends. Use those low-level values when a backend needs descriptor reflection
instead of the generated `Draw` record.
