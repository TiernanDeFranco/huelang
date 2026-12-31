# Native Metal indexed/depth example

```sh
hue build examples/render_metal_indexed --shader-backend metal --backend c --out /tmp/hue-metal-indexed
/tmp/hue-metal-indexed
```

This ordinary Hue program uses `std::render` and `std::render::target` for
indexed draws with nonzero first-index, base-vertex and first-instance values,
depth test/write, explicit culling, and straight and premultiplied blending.
The first depth-writing red draw occludes farther green; front cull discards a
near green draw; the transparent blue and premultiplied green pass in front
without writing depth. A second shader samples the first target's D32 depth.
All 16 pixels must be (64,128,64,255) and all 16 depth-derived pixels
(64,64,64,255) in **each** automatic/forced direct mode. Errors are checked for
stale/out-of-range indices, self-sampling depth, and destroying an owned depth
texture directly. The index data is corrected through the ordinary persistent update API, and a
completed GPU interval must be reported by the generic statistics API. No
runtime shader compiler or window is needed.

The current provider specializes its graphics attachments to RGBA8 offscreen
and BGRA8 windows. Additive blending, additional color formats and GPU compute
are intentionally not part of this milestone.
