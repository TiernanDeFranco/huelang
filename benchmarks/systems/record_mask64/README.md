# In-place unsigned 64-bit record bitmask update

Synthetic packed-flags workload, not an engine measurement: each of four
u64 words becomes `((old & keep) | set) ^ toggle`. The independent
symbolic verifier produces 18 obligations for the Hue kernel; only the
reviewed FFI boundary supplies the initialized writable Frame. The C
reference uses the direct expression, with an independent volatile
scalar oracle for exact high bits, all-one patterns, zero/ragged/full
counts and untouched suffixes. Checked Rust uses a pointer conversion at
the reviewed FFI entry. Reproduce using run-windows.ps1 and
../perro_rotate/paired.py.

Five alternating native process pairs, 25 samples per size:

| Records | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 0.760520 | 0.169465 | 0.105897 |
| 2048 | 6.122189 | 1.579460 | 1.090555 |
| 8192 | 25.884408 | 6.829885 | 4.617641 |

3.79x improvement at 8,192; still 1.48x the paired C runtime. In separate
same-driver runs, Hue C 4.829 us, checked Rust 4.028 us; all oracles pass.
The same type-preserving 128-bit pack/transposition paths now cover u64
bitwise ops, independently proved add/subtract, and fixed shifts 0..63.
General u64 multiplication, dynamic shifts, division and signed lanes
are intentionally not vectorized by this transform. Tests exercise 18
bitwise modes and 6 checked arithmetic modes, 68 counts and 5 variants
(8,160 exact cases per backend/profile/CPU) with separate fallback tests.
Prior f32/f64 and u32 paired ratios unchanged within noise.
