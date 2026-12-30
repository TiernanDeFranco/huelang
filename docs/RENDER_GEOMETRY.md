# Render geometry helpers

`std::render::shapes`, `std::render::sprite` and `std::render::mesh` sit on
the fixed-capacity canvas batch. They do not allocate while a frame is being
recorded. Every operation checks space and input ranges before writing.

```hue
use std::math::{Vec2, Vec3};
use std::render::batch as draw;
use std::render::shapes;
use std::render::sprite;
use std::render::mesh;
use std::render::transform;

let mint = draw::Color { red: 0.2, green: 0.8, blue: 0.6, alpha: 1.0 };
let p = Vec2 { x: 80.0, y: 60.0 };
let size = Vec2 { x: 240.0, y: 120.0 };
let circle_center = Vec2 { x: 200.0, y: 180.0 };
status = #shapes::rounded_rect[batch, p, size, 18.0, &mint];
status = #shapes::circle[batch, circle_center, 36.0, &mint];
```

`gradient_rect` uses the same 40-byte vertex format as the canvas shader.
Color is smoothly interpolated across the two triangles. Solid primitives use
the negative-U fast path and skip atlas sampling.

`sprite::region` accepts normalized top-left UVs. `sprite::nine_slice` takes a
single border size in destination pixels and derives the matching source
fractions. `sprite::nine_slice_edges` accepts all four borders.
`sprite::transformed` takes a row-major `std::math::Mat3` and sends
one transformed quad to the batch. The entire quad remains one span.

`mesh::draw` accepts tightly packed XYZ positions, u32 triangle indices and a
pointer to a row-major `std::math::Mat4`. Its typed C bridge converts the
matrix once to the column-major Vulkan convention.
`mesh::draw_instanced` accepts `&[Mat4]` and converts each transform in order.
`mesh::draw_instanced_raw` remains available for a packed column-major float
transform array. `mesh::plane` and `mesh::cube` generate indexed primitives
into the same fixed batch without allocating.

The batch limits remain 16,384 vertices and 128 adjacent spans. Circle and
rounded-rectangle tessellation is clamped to 128 and 128 segments per corner.
Mesh indices are checked before any vertices are written. A failed operation
leaves prior batch data intact.
