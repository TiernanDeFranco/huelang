# In-place Vec3 integration

Synthetic CPU batch using the strict component-wise formula
position = position + velocity * dt. This is analogous to the particle
position update in Perro's water_flip.wgsl, pinned e0953ad0947f1f66f50d3ea3c49463de867b9d97,
not a measurement of that GPU shader or the whole engine.

The private Hue kernel proves independent storage, valid lengths, current
element reads and writes, no allocations or local trust. The reviewed C
entry contract supplies live, initialized storage. The independent C
oracle disables contraction, compares bit-exact finite results, signed
zero, infinities, NaN class, untouched output suffix and unchanged velocity
across 19 boundary counts and 5 factors. Rust uses checked slices with an
unsafe FFI conversion only at entry. Timings are repeated in-place
updates rather than a copy into a distinct output array.

Run run-windows.ps1 with the portable toolchain. It builds both Hue
backends and checked Rust against the same paired C kernel. For matched
old/new use adjacent perro_rotate/paired.py (five alternating pairs).

The Cranelift release optimizer admits independently verified record maps
that use the old destination element as one operand. Every iteration loads
its current element, and any separate reader must have the original
full-view Disjoint contract. No speculative aliasing check, intermediate
array or runtime bounds check is introduced. The flat path requires
identical ordered expression graphs across fields. Cross-field maps use
the transverse packed path, and recurrence/effectful loops are not admitted.

Five alternating native process pairs, 25 inner samples per size:

| Vectors | Old Cranelift (us) | New Cranelift (us) | Paired optimized C (us) |
|---:|---:|---:|---:|
| 256 | 0.43995 | 0.07545 | 0.03395 |
| 2048 | 3.48900 | 0.89545 | 0.50725 |
| 8192 | 14.20815 | 3.71790 | 1.96460 |

At 8,192, 3.82x faster than the old scalar path, still 1.89x slower
than the matched optimized C time. Separate same-driver runs of Hue C and
checked Rust produced 2.645 and 2.804 us medians at 8,192, with their own
paired C times of 1.911 and 2.771 us. All execute the same strict oracle.
The original rotation benchmark retained 15.507→15.604 us at 8,192
(its paired C also varied), and interpolation 4.788→4.600 us: no
material regression observed. No whole-engine or universal claim.

The native oracle matrix covers 18 modes (2/3/4 fields, one or two
operands, both load orders when reading a separate slice, flat and
cross-field expressions), 68 counts and 3 factors: 3,672 cases per
backend/profile, both baseline and native CPU. It asserts packed lowering,
appropriate transposes, exact old-lane values and untouched tails/readers.
A loop-carried recurrence remains scalar and overlapping source/destination
is rejected by the original verifier.
