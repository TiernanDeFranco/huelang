# Native high-level Metal example

On Apple silicon with the offline Metal SDK and an active macOS desktop:

```sh
hue build examples/render_metal_triangle --shader-backend metal --backend c --out /tmp/hue-metal-triangle
/tmp/hue-metal-triangle
```

This Hue source uses ordinary shader imports, generated Draw/pack, the generic
render and target APIs, and the normal Cocoa window provider. The Metal factory
opens the native backend; the shader compiler produces metallib artifacts at
build time, not runtime. No dynamic renderer plugin is required.

Exit 0 means both texture/sampler and storage-buffer graphics shaders produced
exact magenta RGBA pixels in both automatic and forced-direct modes (64 pixels
total), and at least one window drawable was actually presented. The brief
self-closing window is needed to verify presentation. The opt-in diagnostic
counter records successful drawable timestamps; it is not Metal API validation.
Texture/sampler shaders and canonical guarded storage reads use device-supported
Tier 2 tables; both storage and texture native artifacts are required by this
example. Unsupported pointer shapes retain direct bindings.

This example requires a unified-memory Metal device. It does not exercise
indexed draws, depth, blending, compute, mesh shaders or an entire game renderer.
