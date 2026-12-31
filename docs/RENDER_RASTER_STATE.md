# Explicit triangle-list raster pipelines

The old PipelineState keeps its existing two-field depth/straight-alpha path.
RasterState independently selects compare, depth write, blend mode, cull mode
and winding; useful for standard opaque geometry, sorted transparent materials,
premultiplied UI and additive particles. Provider ABIs 1–4 remain supported;
the optional v5 callback is required for explicit raster state. Unsupported
providers reject it instead of silently using the wrong render state.

    let state = render::RasterState {
        depth_compare: render::depth_less_equal(),
        depth_write: 0,
        blend_mode: render::blend_straight(),
        cull_mode: render::cull_back(),
        front_face: render::front_ccw(),
    };
    status = #render::raster_pipeline[device, shader, &state, &mut pipeline];

No depth write with depth off is allowed. CPU validation of named mode values
occurs once at pipeline creation, never per vertex or fragment. Compare modes
include less, less-equal, equal, greater, greater-equal, not-equal, always and off.
Additive uses straight source alpha times source color plus destination color;
the alpha channels add, and normalized attachments clamp the accumulated values.
HDR RGB may exceed one. Cull mode is none/back/front. Winding follows
the native rasterizer viewport convention. No topology, depth-only target or
custom blend-factor claim yet.

## Verified native cases (Windows Dec29)

tests/native/render_raster_gpu.c renders real target pixels with the existing
quad shaders. In both bindless and forced fallback modes:

- less + write: red survives a later equal-depth green draw (255,0,0,255).
- less, no write: green replaces red (0,255,0,255).
- less-equal: equal-depth green replaces red.
- alpha128 straight and premultiplied textures: sRGB red188 over black.
- two alpha128 additive red draws: red255.
- back culling flips when changing winding: CCW black, CW red for the test quad.
- Invalid write with depth off rejected; no Vulkan validation errors.

Native C11 strict compilation passed. Existing indexed GPU target regression
still matches previous full target hash 0f80fda1ecd27e79 in both binding modes.
Mock backend target test passed. The render_indexed Hue example compiled
release using both C and Cranelift, ran five native frames in each of the two
GPU binding modes, no validation errors. Preexisting calibration lookup
warning observed. Use the shader-capable Windows compiler, copied compatible
std and SDK; MSYS2 runtime path for optional validation layer.

Next: consume this API in real PerroC material variants ported from original
Rust WGSL, then add depth texture/shadow passes and benchmark matched scenes.

## Apple Silicon additive verification

The existing Metal raster API now uses the documented additive source-alpha
factor, with source and destination alpha factors both ONE. The offscreen
native M1 fixture checks each of 4,096 RGBA8 and 3,072 RGBA16_FLOAT pixels in
automatic native argument-table and forced-direct modes. RGB with zero
alpha contributes nothing; single and successive fractional-alpha layers
add their weighted RGB and alpha; normalized lanes clamp, and floating RGB
retains values above one. A mismatched target-format pipeline and invalid
raster enum remain rejected without losing valid draw state. The ordinary
Hue fixture also uses `render::blend_additive()` and precompiled artifacts;
it runs after private project sources and build cache are removed.

## Windows D3D12 additive verification

Corrected the D3D12 raster pipeline to use SRC_ALPHA for additive source
RGB. With a nonzero white layer at zero alpha, the original provider
incorrectly produced RGBA (255,255,255,16) over the clear value
(32,64,96,16). The corrected provider preserves the clear value and
matches 4,096 exact RGBA8 plus 3,072 exact RGBA16_FLOAT pixels using the
same HueSL source as the Metal oracle, compiled offline with DXC. The
fixture checks each intermediate layer, linear HDR above one, UNORM
saturation, and 3,072 existing opaque, straight and premultiplied blend
control pixels. It also checks incompatible target formats, invalid
enums, explicitly unsupported forced bindful mode, accepted exact-size
synthetic dispatcher ABI 1–8 tables and rejected unknown ABI. The real
D3D12 backend remains ABI 7. The native debug layer reported no errors.

The installed Windows SDK and x64 Visual Studio developer environment can
run the opt-in `cargo test --locked --test d3d12_artifacts -- --ignored`
fixture with `HUE_TEST_DXC` set to the installed DXC path. This headless
native RHI oracle uses an actual HDX1 artifact rather than a separately
authored shader. The generic `#render::open_offscreen[0, validation, &mut status]` also
selects D3D12 for Windows/HDX artifacts. It uses the existing device, GPU
queue, resource, raster and readback implementation without a window or
swapchain. Use an explicit target and `render::create_native_raster_pipeline@`
with the generated program's `vertex_dxil`, `fragment_dxil`, bindings and draw
size (the existing `#render::target_raster_pipeline` macro uses the SPIR-V/Metal
program fields). The generic factory does not alter the existing pipeline APIs.
`render::begin_pass` (the swapchain pass) reports `unsupported()` without
consuming the current frame. Nonzero force remains unsupported; no bindful
or compute capability is added by the factory. Ordinary window creation and
presentation remain unchanged.

### Surface-free Vulkan

On hosted Windows and Linux, `#render::open_offscreen[force, validation, &mut status]`
selects the Vulkan backend for Vulkan shader artifacts. Supply the Vulkan
headers and loader library as usual (Windows `vulkan-1`, Linux `vulkan`).
The returned device has no surface, swapchain, acquisition/presentation
semaphores or hidden window. Use explicit targets (RGBA8 sRGB is the offscreen
default), `#render::target_raster_pipeline`, and target readback. The default
swapchain pass is unsupported; rejecting it does not end the open frame.
Force bindful fallback remains available, while zero chooses the existing
capability-based binding mode. GPU resource lifetime, command submission,
frame retirement and readback use the same Vulkan implementation. The native
windowed factory and its WSI behavior are unchanged. Linux does not acquire
new window-system support from this factory. The opt-in native regression
`vulkan_headless` checks actual SPIR-V raster pixels, multiple in-flight
frame slots, stale handles, zero WSI/semaphore/window calls, and the existing
hidden-window presentation path. It does not establish Linux GPU or compute
behavior without a separate execution on that platform.
