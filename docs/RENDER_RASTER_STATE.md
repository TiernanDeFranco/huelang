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
the alpha channels add and clamp. Cull mode is none/back/front. Winding follows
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
