# HueSL shaders

A `.huesl` file can define a graphics pipeline, a portable compute map or
a reusable library. Import a pipeline from Hue
with an ordinary module path. The compiler checks the shader, folds constants
and embeds the vertex and fragment SPIR-V for both descriptor modes. The
executable needs no shader files or runtime shader compiler.

Start with the [Hue checkerboard](../examples/render_quad_hue/README.md)
for a custom shader or the [2D, 3D and text example](../examples/render_scene/README.md)
for the built-in canvas. The [C99 example](../examples/render_quad/README.md)
also shows how to supply GLSL compiled outside Hue.

## One pipeline in one file

This is a complete `src/shaders/quad.huesl`. It expects four floats per
vertex, with XY in clip coordinates and ZW holding the texture coordinates.

```wgsl
@draw var<storage, read> vertices: array<vec4<f32>>;
@draw var image: texture_2d<f32>;
@draw var filtering: sampler;
@draw var mvp: mat4x4f;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let record = vertices[index];
    return VertexOutput(mvp * vec4<f32>(record.xy, 0.0, 1.0), record.zw);
}

@fragment
fn fragment(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(image, filtering, uv);
}
```

In [the Hue application](../examples/render_quad_hue/src/main.hue), import
`pkg::shaders::quad` and `std::render`. Create the pipeline once, outside a
frame. The macro borrows the fields of a named program for the factory call.

```hue
let shader = quad::program();
status = #render::pipeline[device, shader, &mut pipeline];
```

Depth testing and blending default to off. To enable depth testing with
writes, supply a state before the output argument. Set `alpha_blend` to
`1` for straight-alpha blending.

```hue
let state = render::PipelineState { depth_test: 1, alpha_blend: 0 };
status = #render::pipeline[device, shader, &state, &mut pipeline];
```

Importing the shader makes [`quad::Draw` and `quad::pack`](HUESL_DRAW.md)
available before Hue type checking. Prepare the packed data once when the
handles and matrix are constant. Use the same code in both descriptor modes.

```hue
let draw = quad::pack(quad::Draw {
    vertices: quad::buffer(buffer),
    image: quad::texture(image),
    filtering: quad::sampler(sampler),
    mvp: transform::identity4(),
});
status = render::set_pipeline(device, pipeline);
if status == 0 { status = render::push_constants(device, &draw); }
if status == 0 { status = render::draw(device, 6, 0); }
```

Each handle occupies four bytes. The compiler assigns the descriptor slots,
emits the fallback reflection and generates the native heap access. The
Vulkan backend checks reflected handle generations in both modes. Keep
resources alive through submission and keep the vertex range within the
buffer. A shader without any draw fields has an empty binding table and needs no
push call.

The exported `Program` record contains four fixed-size word arrays,
`vertex_bindless`, `fragment_bindless`, `vertex_fallback` and
`fragment_fallback`, plus `bindings` and `draw_size` in bytes. Each field
also has a same-named module function for independent access. Ordinary Hue
`pub use` can re-export these items. Two files named `quad.hue` and
`quad.huesl` in one directory are ambiguous.

## Share shader helpers

Declare public functions, constants, aliases and structs with `pub`. Here is
[geometry.huesl](../examples/render_quad_hue/src/shaders/geometry.huesl).

```wgsl
pub const fn half(value: f32) -> f32 {
    return value * 0.5;
}
```

In the root shader, import names individually. An alias is local to the
importing shader.

```wgsl
use "./geometry.huesl"::{half as half_size};
const QUAD_SCALE: f32 = half_size(1.5);
```

Use `record.xy * QUAD_SCALE` to scale each position. The compiled constant
is `0.75`. The same helper can also take runtime arguments inside a shader
function. The compiler retains the GPU function when needed and removes
unused helpers per stage.

Imports are relative to the importing file, use forward slashes, and stay
inside the same source root and package. Transitive imports share definitions.
The compiler rejects cycles, private imports, local shadowing of module names
and the reserved `_huesl_` prefix. Only the root shader declares entry points
and draw resources. A graph can contain 64 files and 1 MiB of source in total.

## Work removed at build time

Use ordinary immutable locals for fixed calculations. For example, given
the imported `half_size` helper above, the fragment below emits the same
color as `return vec4f(0.4375);`. The SPIR-V needs no helper call or branch.

```wgsl
@fragment
fn fragment(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let seed = 0.75f;
    let light = half_size(half_size(seed)) + 0.25;
    let enabled = light >= 0.4;
    if enabled { return vec4f(light); }
    return vec4f(half_size(pos.x));
}
```

The compiler checks both paths before pruning. It follows concrete scalar
values through unary and binary operations and straight-line, side-effect-free
calls in either stage. A stage input, mutable load or texture read stays
dynamic. The pass preserves expression order and never moves a calculation
across interpolation. After 32 nested calls or a budget of 65,536 expression
and function visits per variant, remaining work stays in the shader.

During repeated checks in one compiler session, Hue rechecks import paths,
visibility and cycles. Identical composed source can reuse validated output
from a bounded cache of eight programs (up to 512 KiB each including source).
Failed compilations are never cached.

## Current scope

- HueSL uses WGSL syntax with the extensions above. The compiler uses Naga
  to check each variant and emit SPIR-V 1.6 with entry point `main`.
  One vertex stage pulls vertices using built-ins. One fragment stage returns
  a single `@location(0) vec4<f32>` color. Its varying inputs must match
  vertex outputs. A mesh stage may share the vertex interface. Pipeline
  overrides are unsupported. Descriptor fallback only changes resource access.
- Up to 16 draw handles can reference read-only storage arrays, sampled
  `texture_2d<f32>` images and samplers. Storage arrays share one element type.
  Direct `@binding`, `@group` and immediate declarations are reserved for the
  compiler. The underlying C RHI accepts up to 128 bytes of custom draw data.
- A `const fn` has scalar `bool`, `i32`, `u32` or `f32` parameters and result
  and one return expression. Calls in module constant initializers can nest.
  Specialization allows 32 levels, 1,024 calls and 1 MiB of generated
  declarations. Recursion is rejected. Shader helpers run in the shader
  language and cannot invoke host Hue functions.
- Run `hue verify examples/render_quad_hue --audit --deny-unchecked` to
  check the host and shader together. Shader diagnostics use `HUE-R014`
  with the original shader location and the Hue import site. The host audit
  records trusted native boundaries. It does not prove GPU memory accesses.

## Shader helpers and optional stages

Import only the functions used by the shader. For example,
`use std::color::{grade, reinhard};` loads packaged shader code. Modules in
[the shader library](../std/src/render/shaders/lib) cover math, color,
lighting, normal encoding, noise, signed distances, easing and texture sampling.
Host `std::math` values cross the draw boundary through the generated packer.
Shader helpers compile as WGSL and unused helpers are removed from each stage.

The [stages example](../examples/render_stages/README.md) combines a
portable map, a mesh stage with a vertex fallback, offscreen rendering and
a full-screen postprocess.

```wgsl
@compute @workgroup_size(64)
fn transform(value: u32, index: u32) -> u32 {
    let a = value * 3u + index;
    return a ^ (a >> 16u);
}
```

One checked scalar expression produces Vulkan SPIR-V and a C99 loop exposed
to Hue as `map::run_cpu`. The C generator emits numeric literals and fixed
operations from the checked IR. Shader text never becomes host C. Portable
maps support immutable locals, unsigned addition, subtraction, multiplication,
bitwise operators, shifts, min and max. Workgroup width is 1 through 256.
Use separate input and output slices of equal length. Prepare capacity once.
Dispatch synchronously between frames. A partial workgroup checks its bounds.
Atomics, shared state and arbitrary compute kernels are outside this subset.

For mesh shading include `enable wgpu_mesh_shader;` and add an
`@mesh(output)` entry to the ordinary vertex and fragment pair. The compiler
checks triangle topology and requires the same vertex output record. Use
`#render::mesh_pipeline` to select the supported path at creation and
`render::draw_mesh(device, groups, fallback_vertices)` for submission. Use
`#render::pipeline` to force the vertex path. The author supplies the equivalent
vertex algorithm. Descriptor mode is independent of that choice.

## Inspect and reload a shader

```sh
hue shader examples/render_stages/src/post.huesl --out post.hsp
hue shader examples/render_stages/src/map.huesl --out map.spv
```

Omit `--out` for just the JSON report. The default import root is the
shader's directory. Pass `--root` for a larger source tree. Reports include
the emitted SPIR-V word storage in bytes and instruction counts including
declarations. These counts describe the module, not GPU execution time.

Graphics output bundles include both binding modes, reflection and a layout ID.
For trusted local development builds, use `reload::pipeline@` between frames.
It checks the layout ID against `post::layout_id()`, creates the replacement
and preserves the old pipeline on failure. Rebuild the host application after
a change to the draw interface, storage layout or mesh stage presence. Normal
builds embed shaders and do not perform file I/O during rendering.

## Standard canvas

Import `std::render::batch as draw` and `std::render::shaders::canvas`.
The [canvas shader](../std/src/render/shaders/canvas.huesl) pulls five
two-float pairs per vertex (40 bytes) for clip position, UVs and color.
Cubes transform their eight corners once and emit 36 triangle vertices.
Interpolated tint supports gradients. Solid primitives use a negative U coordinate
to bypass the atlas sample. Sprites and glyphs sample the single mip level.

```hue
let shader = canvas::program();
let batch = #draw::open_canvas[device, shader, &mut status];
```

Check the returned handle. During a pass, call `draw::begin` with the
framebuffer dimensions, append primitives, and call `draw::flush` before
ending the pass. Release GPU resources with `draw::dispose(device, batch)`
between frames and release CPU storage with `draw::close(batch)`.

| Operation | Data |
|---|---|
| `rect`, `triangle`, `sprite` | Top-left pixel coordinates, linear RGBA tint and straight alpha |
| `text` | UTF-8 bytes, pixel origin and scale. Built-in 5×7 printable ASCII with `?` for unsupported characters |
| `font::draw` | UTF-8 bytes and a loaded TrueType or OpenType face, with fractional advances and pair kerning |
| `triangles`, `cube` | XYZ triangles or cube size, column-major model-view-projection matrix with Vulkan depth in [0, 1], depth test and writes |

A batch holds 16,384 vertices and 128 consecutive runs. Changing texture
or depth mode starts a new run. Flush preserves order and uploads the
vertex stream once for a nonempty batch. A failed append leaves earlier
geometry intact. See the [batch API](../std/src/render/batch.hue) for the
exact signatures.

### Load a font on Windows

Use [`std::render::font`](../std/src/render/font.hue) for a scalable font
source. Bake the glyphs once between frames. This excerpt from the
[scene](../examples/render_scene/src/main.hue) uses a file path.

```hue
let sample = "Café 4,20 €";
let face = font::load@(device, CStr::literal("C:/Windows/Fonts/segoeui.ttf"),
    42.0, sample.bytes(), &mut status);
```

Check `face.is_null()` before use. For embedded data, pass a byte slice in
place of the path to `font::load_bytes@`. The source can be released after
loading. The Windows loader uses DirectWrite Factory5 and accepts files up
to 64 MiB and em sizes from 1 to 128 pixels. The atlas holds printable ASCII
plus selected extra characters from the UTF-8 sample, up to 512 entries
total, subject to atlas space. Unprepared or missing glyphs fall back to
`?` or a blank half-em advance.

```hue
let mut metrics = font::Metrics { width: 0.0, height: 0.0 };
status = font::measure(face, sample.bytes(), 1.0, &mut metrics);
if status == 0 {
    status = font::draw(batch, face, sample.bytes(), 32.0, 48.0, 1.0, &mint);
}
```

Measure static text once. Draw from a top-left origin during a batch, with
scale 1 at the baked size. Layout handles newlines and legacy pair kerning.
For wrapping, fallback faces and prepared Windows shaping, see
[text layout](RENDER_TEXT.md). For glyph preparation during the asset build,
see [baked fonts](BAKED_FONTS.md). Keep the face alive through submission. Between frames
release its texture with `font::dispose(device, face)`, followed by
`font::close(face)` to free CPU memory.

## Reproduce the checks

From the checkout root, run the import, specialization and pipeline tests.
The optional SPIR-V validation test needs `spirv-val` on PATH. The batch test
uses a recording backend and runs without a Vulkan SDK or display.

```sh
cargo test --locked --lib shader::
cargo test --locked --test huesl
cargo test --locked --test huesl validate_shipped_programs_for_vulkan_13 -- --ignored
cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_batch.c -o target/render_batch_test
./target/render_batch_test
```

On Windows, run the font regression with a local CFF OpenType path to test
both file and memory loading. With no argument it tests the default TTF.

```sh
cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_font.c -o target/render_font_test
./target/render_font_test C:/Windows/Fonts/FrankRuhlHofshi-Regular.otf
```

For a GPU check, build each linked example with the commands in its README.
Compare the C and Cranelift builds with `HUE_RENDER_FALLBACK` set to `0`
and `1`. On a bindless device only the mode label should change in the
scene, and the checkerboard should be identical.
