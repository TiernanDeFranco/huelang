# Packed unsigned record quantized-channel arithmetic

Synthetic systems test: expand an 8-bit channel from each of four u32
words into a 16-bit-scale value plus one, `(word >> 16 & 255) * 257 + 1`.
This is not a measured Perro hotpath. Same independently verified Hue
symbolic loop and audited C boundary as record_bitmask. Only fixed shifts
0..31 and independently checked unsigned addition, subtraction and
multiplication are admitted. The packed operations preserve the proven
scalar results, and dynamic shifts, division and signed arithmetic remain
in their original lowering. Exact scalar tails and disjoint-view gates are
unchanged. No runtime check or memory proof is disabled.

Five alternating native process pairs, 25 samples per size:

| Records | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 1.350975 | 0.142629 | 0.053323 |
| 2048 | 10.939630 | 1.168166 | 0.427736 |
| 8192 | 43.352024 | 4.805697 | 2.352924 |

At 8,192 records, 9.02x faster than previous Cranelift but still 2.04x
paired direct optimized C. Same-driver checked Rust 2.234 us and Hue C
2.182 us in separate runs. All paths validate exact independent volatile
scalar oracle, including untouched suffix, 19 counts and five variants.
6 widths/order cases x68 counts x5 variants (2,040 cases per backend,
profile and CPU) verify high-bit left shifts, right shifts, multiplication,
subtraction, masks and mixed-field permutations. Valid dynamic shift
remains scalar. Reproduce with run-windows.ps1 and paired.py from
../perro_rotate. No claim of general superiority over optimized C.
