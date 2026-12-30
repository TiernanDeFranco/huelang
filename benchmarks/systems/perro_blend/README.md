# Common-time animation Vec3 interpolation kernel

Extracts the per-component f32 formula from Perro's interpolate_values
for Vec3 and Transform3D position/scale in
perro_source/core/perro_animation/src/sampling.rs at pinned commit
e0953ad0947f1f66f50d3ea3c49463de867b9d97. This is a synthetic batch of
homogeneous vectors with the same interpolation factor, not the full
animation engine, enum dispatch, easing, or quaternion interpolation.

The two read views may alias each other, but the output must be proved
disjoint from both complete views. The Hue body is independently verified.
The reviewed C entry contract supplies initialized FFI storage. The C
driver disables contraction and compares an independent volatile scalar
oracle, bit-exact finite values including signed zero, NaN classification,
infinities, and untouched output suffixes across 19 boundary lengths and
5 interpolation factors. Rust uses checked slices with an unsafe FFI
conversion only at entry.

Run run-windows.ps1 with the portable toolchain. It builds both Hue
backends and the checked Rust baseline against the same paired C driver.
Run the neighboring perro_rotate/paired.py with matching old and new
executables for alternating process pairs. No timing while compiling or
running other tests.

Automatic release-mode Cranelift lowering recognizes independent maps with
one or two input records and an explicit disjoint full output view. When all
records have the same tightly packed width and their expression graphs are
identical under substitution of the corresponding field, whole packed
chunks can be computed directly (no transposition). Mixed field counts or
different component formulas use the exact transverse packed map instead.
Neither path changes floating-point order or introduces extra trust.

Five alternating native process pairs (25 inner samples per size):

| Vectors | Old Cranelift (us) | Flat Cranelift (us) | Paired optimized C (us) |
|---:|---:|---:|---:|
| 256 | 0.48035 | 0.10910 | 0.04675 |
| 2,048 | 4.22410 | 1.08155 | 0.65075 |
| 8,192 | 17.45630 | 4.83395 | 3.26065 |

The 8,192-vector kernel improved 3.61x, still 1.48x the paired optimized C
time. Separate same-driver runs of Hue's C backend and checked Rust also
passed the exact oracle; 8,192 medians were 3.708 us and 3.713 us,
respectively (their own paired C medians 3.206 and 3.665 us). No whole
engine or universal C comparison is implied.

A subsequent byte-induction loop and bounded 16-record unroll keeps exact
4-record cleanup and scalar tails. The smaller 8-record unroll did not
reduce the PE size and was slower at 2,048/8,192 in directly interleaved
runs. In the final independent comparison against the initial flat path,
the 256-vector median improved 0.10895 to 0.08365 us (23% less time);
2,048 and 8,192 were essentially flat (1.0672 to 1.0634 us, 4.8191 to
4.77755 us). The earlier 5-pair run measured 4.549 us at 8,192, so the
larger-workload advantage is not robust. PE size increases 512 bytes.
The new 1,224-case oracle matrix covers 2/3/4-field shapes, one/two
inputs, counts 0..67, and three factors on both native backends/dev and
release, including exact partial-group results.
