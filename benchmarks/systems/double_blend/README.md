# Double-precision in-place Vec3 interpolation

A synthetic systems/numerical workload: the common-time interpolation
formula a + (b - a)*t in f64, updating the old destination in place. It
is an f64 counterpart to the f32 Perro-inspired interpolation benchmark,
not actual double-precision code in Perro.

The private Hue routine verifies access extents and complete separation
from the separate read-only source; the C caller is a reviewed FFI
boundary. Strict floating-point order, exact finite and signed-zero
results, NaN classification, infinities and untouched suffix and reader
are compared with an independent volatile scalar oracle across 19 sizes
and 5 factors. The checked Rust baseline uses an unsafe pointer conversion
only at the reviewed C entry. Run the Windows runner with the portable
toolchain, and neighboring perro_rotate/paired.py for alternating pairs.

The compiler specializes a homogeneous f32 or f64 record map based on its
scalar layout. f32 retains four native lanes; f64 uses two lanes with
exact 16-byte groups and scalar tails, without reading or writing padding.
The original type, effects, bounds and alias proof gates still apply.

Five alternating native process pairs (25 inner samples per size):

| Vectors | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 0.49970 | 0.15565 | 0.09695 |
| 2048 | 4.57900 | 1.70890 | 1.44655 |
| 8192 | 19.40155 | 9.35240 | 8.09985 |

At 8,192 we obtain 2.07x speedup, still 1.15x the paired C time.
Separate same-driver runs of Hue C and checked Rust yielded 7.836 and
7.533 us (respective C 8.183 and 7.957 us). Original f32 map regressions
were flat relative to their matched C baselines.

The f64 native correctness suite covers 18 same-width in-place
configurations (both input orders, flat/cross-field, widths 2--4),
9 mixed-width 2--4 field maps with uniform records including negation,
and 6 separate/in-place division configurations. Counts 0--67 and three
or five value variants make 7,548 exact cases per backend/profile/CPU,
plus a mixed f32/f64 scalar-fallback fixture. No universal language
performance claim.
