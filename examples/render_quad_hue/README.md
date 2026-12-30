# Vulkan checkerboard in Hue

This Windows x64 example renders a textured quad through `std::render`.
[`quad.huesl`](src/shaders/quad.huesl) holds both shader stages and their draw
resources. It imports a `const fn` from [`geometry.huesl`](src/shaders/geometry.huesl)
to compute the quad's scale at compile time. The ordinary Hue import
`use pkg::shaders::quad;` gives the application the compiled SPIR-V variants,
fallback reflection, and push-data size. Use `quad::program()` and
`#render::pipeline[device, shader, &mut pipeline]` to create the pipeline.
See [HueSL](../../docs/HUESL.md) for the shader language and its limits.

Each `@draw` resource contributes one 32-bit handle to the host draw data,
in declaration order. The draw issues the same commands in native bindless
and auto-bind fallback modes.

Build from the repository root with a Hue compiler that supports `.huesl` and
a Vulkan SDK with Vulkan 1.3 headers and an x64 loader import library. The
shader binaries are embedded in the executable. The demo requests the
optional Khronos validation layer and runs on a Vulkan 1.3 GPU with a desktop.

```powershell
hue verify examples/render_quad_hue --audit --deny-unchecked
hue build examples/render_quad_hue --c-include "$env:VULKAN_SDK/Include" --c-library-path "$env:VULKAN_SDK/Lib" --out target/hue_quad.exe
./target/hue_quad.exe
```

Use Escape or the window close button to exit. Set `HUE_RENDER_FALLBACK=1` to
force auto-binding. Set `HUE_RENDER_TEST_FRAMES` to a positive frame count for a
bounded run. The default selects native bindless when supported.

## Custom backends from Hue

Build a C provider around the [RHI header](../../std/src/render/native/rhi.h).
Export a factory that returns the `rhi_t *` from `rhi_init` through a `void *`
return value. Link that source into the Hue application. The `std::render`
bridge supplies the dispatcher. Shared shader assets can use
`render::create_pipeline`, with SPIR-V supplied as slices of `u32`. A provider
with its own shader format can use `render::create_backend_pipeline` and
slices of `u8`.

```hue
use C "backend.c";
use std::render;

trusted ffi @fn open_custom() -> render::Device
    effects: [Alloc, Dealloc, Acquire(render::shutdown)];
```

Check the pointer for null. Use a live device only within its factory's
ownership scope, and call `render::shutdown` when finished. A custom provider
uses its own surface and link requirements. It can use the RHI without the
Vulkan SDK.
