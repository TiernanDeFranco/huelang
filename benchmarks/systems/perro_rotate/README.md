# Common-parent 3D transform position kernel

Extracts only the position calculation in Perro's pinned
Transform3D::compose (e0953ad0947f1f66f50d3ea3c49463de867b9d97,
perro_source/core/perro_structs/src/structs/structs_3d/transform_3d.rs).
The quaternion is already normalized by the preceding stage. The formula
uses the x64 glam dot/cross operation order: position + rotate(rotation,
scale * local_position). This synthetic common-parent batch is a widened
sibling workload, not Perro's complete eight-way tree, quaternion
normalization or rotation/scale propagation; it omits dirty flags and node
storage. No ECS assumption.

The Hue and checked Rust kernels use the same 12-byte Vec3 layout and
ordinary strict f32 operations. The C driver disables contraction with
clang fp contract(off), separately calculates a scalar reference with
volatile intermediate values, checks bit-exact finite/signed-zero results,
NaN classification, infinities, all output-tail sentinels and three
rotation variants before timing. 15 boundary counts include 0, 1, 3, 4,
5, 15, 16, 17, 8191, 8192. The C driver is externally trusted only at the
FFI boundary; the Hue map itself is independently verified. Rust uses
checked slice indexing and only the FFI pointer conversion is unsafe.
No floating reassociation or approximate math is permitted.

Run on Windows with the portable Hue native bundle:
`run-windows.ps1`. Each backend is compared directly against optimized C
within the same executable, alternating order for five samples, 2,000
iterations per sample, for 256, 2,048, 8,192 children. Build before timing.
Use more interleaved trials when comparing close results.

Initial scratch matched Cranelift 46.685 µs / C 10.360 µs for 8,192
positions. First exact four-iteration packed map using extract/insert
reduced Cranelift to 27.509 µs. Generic SSSE3 shuffle: 22.386 µs.
Two-register SHUFPS-compatible pair assembly and uniform-expression
dedup: 15.461 µs / matched C 10.189 µs on native CPU (67% less time than
initial kernel, still ~1.5× slower than its paired optimized C).
The baseline CPU profile also executes the exact oracle. These figures
are one matched benchmark run, not a whole-engine comparison or claim
that Hue universally outperforms C.

Final guarded candidate, five alternating process pairs (25 inner runs
per size), same C reference and exact oracle:

| Children | Original Cranelift (µs) | Packed Cranelift (µs) | Paired optimized C (µs) |
|---:|---:|---:|---:|
| 256 | 1.466 | 0.488 | 0.294 |
| 2,048 | 11.751 | 3.810 | 2.546 |
| 8,192 | 46.736 | 15.275 | 10.223 |

Run `paired.py --old OLD.exe --new NEW.exe --pairs 5 --out results.json`
after building two executables with the same driver. The independently
verified ordinary-loop optimization is applied in release only and
requires an explicit full-view disjointness contract, exactly recognized
iteration/index/store effects, tightly packed numeric records and a pure
per-element expression graph. A loop-carried mutation falls back to
ordinary lowering; a writable call without proved disjointness is rejected.
No new trusted premises or runtime checks.

The generalized map admits independently sized tightly packed records of
2, 3, or 4 f32 fields, optionally a uniform f32 or by-value Copy record
argument. Both input and output strides are exact. A scalar oracle covers
all nine input/output shape pairs with and without the scalar parameter,
each at lengths 0 through 9 (180 cases), including untouched suffixes
and all vector remainders. The original common-parent workload remains a
regression benchmark: five alternating native process pairs at 8,192
children measured 15.316 us before generalization and 15.373 us after;
the paired C baselines were 10.212 and 10.341 us respectively.
