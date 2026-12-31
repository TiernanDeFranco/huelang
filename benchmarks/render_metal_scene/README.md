# Native Metal 10,000-instance benchmark (Apple Silicon)

Use a compiler built from this checkout, with the offline Apple Metal SDK:

```sh
python3 benchmarks/render_metal_scene/run.py \
  --hue target/debug/hue --runs 3 --out /tmp/metal-scene.json
```

This is a real Hue program, compiled using the release C backend and offline
HueSL Metal artifacts. Its timed renderer uses ordinary `std::render`
commands: one indexed instanced draw, 10,000 quads, 20,000 triangles, a
1920×1080 RGBA8 offscreen target, and a white sampled texture. A deterministic
100×100 grid of colored 12×8-pixel quads covers 960,000 pixels; the rest is
opaque black. No window, screen recording, Perro build or user save is involved.
The C harness only prepares the large CPU-side record array through the existing
native buffer API, packs one source record, reads back through the existing
target API, reports samples and captures raw pixel witnesses.

## Cases

- **Storage/static:** one persistent 160,000-byte buffer of 10,000 float4 records,
  immutable six-index mesh, one draw per frame.
- **Storage/dynamic:** same scene, one 16-byte record updated each frame (tile
  zero moves by one pixel, then back). The CPU creates the source record before
  the timed submit interval. The update itself is inside it.
- **Texture-only:** identical geometry and colors, but vertex coordinates are
  calculated from instance index rather than a storage record. It uses a genuine
  texture/sampler-only Tier 2 compiler artifact when the device supports it.
  Force-direct runs the matching offline direct artifact.

The historical reference below used direct storage pipelines in both automatic
and forced-device cases. The compiler now emits guarded native storage read
variants for this canonical shader, so current automatic runs can use actual
Tier 2 storage tables. The harness queries actual pipeline binding mode; it
never equates device Tier 2 capability with a native shader. The original
reference receipt preserves its source hashes and actual binding mode at
commit `95d475c`; do not relabel those old measurements.

## Timing and proof

Each case runs in a fresh process, 30 warmup frames plus 120 measured frames.
Three rounds alternate the order to reduce systematic ordering bias.
CPU submit begins immediately before `begin_frame` and ends after
`end_frame`: it includes the update where applicable, pipeline/descriptor
binding, draw encoding and submission, not target readback. GPU time is the
ordinary reported completed command-buffer GPU interval, cross-checked against
the exact last Metal command buffer's GPUStartTime and GPUEndTime. An invalid
or stale interval fails the benchmark. Each frame waits on the exact target
producer and reads back the full shared RGBA target after submission;
wait/readback is separately timed, and file I/O is outside both measurements.
This **serialized** method measures individual GPU commands without ambiguity,
not pipelined swapchain FPS or in-flight update throughput.

Each run verifies 1 draw, 20,000 triangles, and either zero or 16 uploaded
bytes per frame. The native diagnostic counters verify direct vs ordered
writes. Every capture (one static, plus one shifted for dynamic) is compared
byte-for-byte to an independent Python geometry/color oracle over all
2,073,600 pixels; the two shader variants must match that same oracle, not
merely each other. Raw images are discarded automatically.

## Measured reference

Apple M1 iMac21,1, macOS 26.6.2 arm64, checkout base `780defb` plus
benchmark/diagnostic source hashes in [apple-m1-results.json](apple-m1-results.json).
All 18 runs passed, 2,160 measured frames (360 per row) and 24 exact full-size
captures. Values below are milliseconds, nearest-rank p95/p99.

| Workload / actual binding | CPU median / p95 | GPU median / p95 | GPU p99 | Readback median |
|---|---:|---:|---:|---:|
| Static, auto direct | 0.051 / 0.073 | 0.221 / 3.520 | 5.401 | 3.889 |
| Static, forced direct | 0.051 / 0.083 | 0.222 / 3.712 | 4.818 | 4.034 |
| Dynamic, auto direct | 0.051 / 0.076 | 0.219 / 3.696 | 4.211 | 3.926 |
| Dynamic, forced direct | 0.050 / 0.076 | 0.215 / 3.342 | 4.494 | 3.747 |
| Texture-only, actual Tier 2 | 0.054 / 0.078 | 0.216 / 3.230 | 3.944 | 3.895 |
| Texture-only, forced direct | 0.050 / 0.074 | 0.214 / 3.654 | 4.889 | 3.848 |

Each dynamic process wrote 2,400 direct bytes (150 × 16, including warmup),
and zero ordered-copy bytes, as previous readback completed each frame.
All static processes wrote zero. Median CPU submit was effectively the same
for the small record update; the GPU intervals have substantial long tails.
Texture-only Tier 2 did not demonstrate a performance advantage here.
The direct and native modes use the same pixel oracle; the static and shifted
captures have SHA-256 `e46f387e18df1074b977a06b2f8b1a0ea25f9a9847fee3a62a5a3d8ad9e8421f`
and `99f7d23f514b227a8d786dcd0fb5614839888ff44506526385e572782e38ff72`.

These results describe this bounded 2D instanced, unlit, serialized workload.
They are not a general 3D game performance result, a Rust/Perro comparison,
a power/thermal controlled experiment, or a claim of GPU throughput at the
median reciprocal. Full per-frame samples, hashes and per-run medians are
in the checked reference receipt. The separate texture-only shader does not
model a compiled storage-bindless workload.
