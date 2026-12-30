# In-place four-word unsigned record bitmask update

Synthetic systems workload representing batch operations on packed flags:
each u32 field becomes ((old & keep) | set) ^ toggle. Not a specific
Perro hotpath or a measurement of engine performance.

The independently verified Hue kernel uses the conservative integer-record
symbolic loop summary: the arbitrary checked iteration establishes every
operation, bounds and initialized write; no trust is introduced inside.
The C boundary supplies initialized, uniquely writable Frame storage.
The C timing reference spells out the identical bitwise expression
directly rather than calling a helper (the foreign C compilation profile
disables inlining). A separate volatile scalar reference checks exact bit
patterns, including high bits and all-ones words, zero/full/ragged counts,
and unchanged suffixes. Both paths repeat 2,001 updates in the timed
section, and compare resulting bytes. The checked Rust baseline uses an
unsafe pointer conversion only at the reviewed FFI entry.

Cranelift recognizes homogeneous u32 2--4-field record maps with
AND/OR/XOR, exact type and memory proofs, current-index writes, and
complete separation from any separate input view. It uses four I32
lanes, exact packed group boundaries and scalar tails. The existing
ordered floating-point paths are unchanged. Shifts, arithmetic and
mixed types not supported by this transform remain in their original
lowering. Run run-windows.ps1 with the portable toolchain, and
neighboring perro_rotate/paired.py for matched alternating comparisons.

Five alternating native process pairs (25 samples per size):

| Records | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 1.295802 | 0.091204 | 0.057321 |
| 2048 | 10.506297 | 0.718491 | 0.429435 |
| 8192 | 41.686407 | 3.602999 | 2.223088 |

At 8,192: 11.57x speedup, still 1.62x the paired C runtime. Separate
same-driver runs of Hue C and checked Rust measured 2.223 and 2.117 us
respectively (their paired C 2.163 and 2.156 us). All exact oracles pass.
The earlier C timing with an un-inlined helper was discarded; the direct
C reference is vectorized under the actual foreign translation-unit
profile. Existing f32 integration/perspective and f64 interpolation
paired ratios show no material regression.

Native coverage includes 9 same-width in-place/separate-reader modes
and 9 mixed widths with high-bit literals, each with 68 counts and 5
mask variants (6,120 exact cases per backend/profile/CPU), plus a
checked-arithmetic/shift fallback case. No universal language superiority
or full-engine claim.
