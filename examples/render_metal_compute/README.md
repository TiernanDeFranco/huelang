# Native Metal portable compute map

```sh
hue build examples/render_metal_compute --shader-backend metal --backend c --out /tmp/hue-metal-compute
/tmp/hue-metal-compute
```

The same checked HueSL u32 map produces a generated CPU loop and an offline
Metal compute artifact. The ordinary `std::render::compute` prepare/run/dispose
interface receives the generated word packet. Native Metal fixed storage
bindings work independently of the graphics binding model; the program
requires actual GPU handles in both automatic and forced-direct modes, then
explicitly checks the CPU fallback.

It verifies every element of a 257-element map, including wraparound and the
partial workgroup, zero and oversized dispatch, stale handle rejection, an
actual GPU-derived index buffer, and exact graphics readback across an ordered
index update. The next GPU compute runs after submitted graphics, without
a manual frame wait. The native test additionally checks malformed packets,
a non-power-of-two workgroup of seven, output preservation on refusal, and
resource destruction. The test runs a built executable after removing its
private sources and shared cache.

This is the existing bounded idle-only synchronous u32 map API, not a general
asynchronous compute graph, writable texture interface, or storage bindless
compiler.
