# Compute, mesh and postprocessing in Hue

[main.hue](src/main.hue) compares the results of a short unsigned map with
the compiler-generated CPU implementation. It draws a triangle to a 512×512
texture and samples that texture through a color grading pass. The program
needs a Win32 desktop, a Vulkan 1.3 device with an sRGB swapchain, a Vulkan SDK
and a Hue compiler built from this checkout.

```powershell
hue verify examples/render_stages --audit --deny-unchecked
hue build examples/render_stages --c-include "$env:VULKAN_SDK/Include" --c-library-path "$env:VULKAN_SDK/Lib" --out target/stages.exe
./target/stages.exe
```

Use Escape to close. To change the grading pass while the application runs,
edit [post.huesl](src/post.huesl) and run the following from the application's
working directory.

```powershell
hue shader examples/render_stages/src/post.huesl --out post.hsp
```

Press R in the application. A failed reload leaves the old pipeline live.
Only use trusted local compiler output. Rebuild the application when the
shader layout changes.

| Input | Behavior |
|---|---|
| [map.huesl](src/map.huesl) | A 64-wide map of independent unsigned integers. The last workgroup checks its bounds. |
| [triangle.huesl](src/triangle.huesl) | One triangle per mesh workgroup or three pulled vertices per triangle. The two paths share a function and push layout. |
| [post.huesl](src/post.huesl) | One full-screen triangle with a sampled image, sampler and exposure parameter. |

| Environment setting | Effect |
|---|---|
| `HUE_RENDER_TEST_FRAMES=6` | Exit after six presented frames |
| `HUE_RENDER_FALLBACK=1` | Force traditional descriptors |
| `HUE_RENDER_CPU=1` | Force the generated C99 map |
| `HUE_RENDER_VERTEX=1` | Force vertex pulling on mesh-capable hardware |
| `HUE_RENDER_RELOAD=1` | Require a compatible `post.hsp` at startup |
| `HUE_RENDER_CAPTURE=1` | Save the pre-grade target to `triangle.bmp` on exit |

The example prints the selected paths, last frame draw count and delayed
GPU timestamp duration. Zero nanoseconds means no timestamp was available.
Use `render::capabilities(device)` to inspect queue support, mesh availability,
descriptor limits, BC compression and memory estimates. Use
`render::stats(device)` for per-frame counts, limit hits and live resources.
The Vulkan pipeline cache lives for the device lifetime.
