# In-place byte record bitmask update

Synthetic flags workload (not an actual engine timing). Each field becomes
`((old & keep) | set) ^ toggle`. The original verifier independently checks
18 obligations in the loop; the reviewed FFI entry supplies initialized
writable storage. The exact same direct C expression avoids artificial
helper call overhead; an independent volatile scalar oracle checks high
bits, zero, all-one masks, ragged/full counts and untouched suffix. Checked
Rust applies the identical function after the reviewed FFI pointer boundary.

Five alternating native process pairs, 25 samples per size:

| Records | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 1.472564 | .026537 | .012694 |
| 2048 | 11.793203 | .179010 | .108846 |
| 8192 | 47.430485 | .719040 | .431434 |

65.96x speedup at 8192, still ~1.67x paired optimized C. Separate same-driver
Hue C and checked Rust medians .424838 and .424938 us with exact oracle pass.
The optimization admits only homogeneous, exact flat-compatible record DAGs
of 2--4 u8 fields, AND/OR/XOR and previously proved add/subtract. Exact
packed chunks and scalar tails; byte shifts/multiply and cross-field
transposes deliberately fall back. Together with the u16 path, 8,160 exact
cases per backend/profile/CPU passed, including scalar fallbacks.
Prior u32/u64 and f32/f64 small/large record paired ratios unchanged.
Run run-windows.ps1, then ../perro_rotate/paired.py for paired timings.
