# In-place unsigned 16-bit record bitmask update

Synthetic packed four-word flags update with audited FFI and independently
verified loop (18 obligations). Identical direct C expression and separate
volatile scalar oracle check exact masks, high bits, zero/full/ragged
counts and untouched suffixes; checked Rust uses the reviewed FFI pointer
conversion and correct borrowed range.

Five alternating native process pairs, 25 samples per size:

| Records | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 1.473013 | .046877 | .024638 |
| 2048 | 11.846177 | .351474 | .208896 |
| 8192 | 47.199250 | 1.734983 | 1.076912 |

27.20x improvement at 8192, still ~1.61x paired C. Independent same-driver
Hue C 1.198451 us, checked Rust 1.172564 us, all exact oracles pass.
This transform admits flat-compatible homogeneous 2--4-field u16 DAGs
with AND/OR/XOR, independently proved add/subtract/multiply and constant
shifts 0..15. Cross-field transpositions, dynamic shifts and divisions
remain original scalar paths. U8/u16 tests cover 8,160 cases per backend,
profile and CPU, plus separate valid byte multiply/shift fallback. Prior
integer and floating record paired ratios materially unchanged. Reproduce
using run-windows.ps1 and ../perro_rotate/paired.py.
