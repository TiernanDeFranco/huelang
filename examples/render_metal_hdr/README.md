# Native Metal HDR scene and tone mapping

```sh
hue build examples/render_metal_hdr --backend c --out /tmp/hue-metal-hdr
/tmp/hue-metal-hdr
```

This ordinary Hue program uses the existing target/raster pipeline APIs and
offline HueSL artifacts. The portable `#render::open_offscreen` factory
selects Metal from the native Mac shader default. It renders a linear RGBA16_FLOAT scene with depth,
then transparent straight-alpha blending that does not write depth. A
post-process samples the HDR target and applies `c/(1+c)` before output to
linear RGBA8 and sRGB RGBA8 targets. A third pass samples the preserved D32
depth.

The same program runs in both automatic and forced-direct binding modes.
Exit 0 requires all 16 HDR pixels per mode to equal native binary16
(2.0, 1.25, 0.625, 0.75), with padded row bytes untouched. Each 16-pixel SDR
readback must match (170,142,98,191) and sRGB (213,197,167,191) within ±1 byte;
depth maps to (64,64,64,255). Wrong format binds and pitches are rejected,
and target-owned textures cannot be destroyed independently.

This tests offscreen HDR and tone mapping, not a native EDR/HDR display swap
layer. The existing Cocoa BGRA8 UNORM layer is unchanged.
