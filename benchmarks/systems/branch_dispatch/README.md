# Branch-local scalar facts

A small command decoder maps opcode/input bytes to tagged integer results. The opcode is naturally reused in each mode's arithmetic. The exact same expression is supplied to ordinary C, with no explicit SIMD or hand specialization. Both use the same native C harness and indirect-call loop; the benchmark measures dispatched calls, not a vectorized batch decoder. `oracle` independently enumerates **all 65,536 input combinations** and every timed checksum is validated. The paired C implementation uses noinline so both kernels have the same call boundary. This is a genuinely conditional benchmark because the timing harness is native C; the decoder itself has no trusted/unchecked memory and verifies normally.

Build the fixture with each matched release compiler: `hue build main.hue --backend cranelift --release --target-cpu native --out old.exe`. Alternate five process pairs with `../perro_history/paired.py --old old.exe --new new.exe --pairs 5 --out paired.json`. Use `python summarize.py paired.json` to show individual input distributions; do not average away their differences. Variant 0 is all opcode 1, variant 1 is pseudorandom 0..5, variant 2 is groups of 32 repeated opcodes, variants 3/4 are independent nearly uniform byte distributions. The uniform cases mostly use the fallback. The C relative ranking is not fixed: code layout, branch prediction and the individual process timings vary.

On Windows i9-9900K, 8,192 operations, five paired processes per build, median microseconds:

| Input distribution | Hue old | Hue new | C paired old/new |
|---|---:|---:|---:|
| All opcode 1 | 13.894 | 11.906 | 13.808/17.774 |
| Random 0..5 | 44.073 | 37.837 | 49.684/50.610 |
| Grouped 32 | 17.193 | 15.404 | 14.748/16.554 |
| Uniform bytes A | 14.889 | 14.711 | 13.397/13.490 |
| Uniform bytes B | 14.713 | 14.589 | 13.248/13.256 |

The selected branches reduce 3 multiplications + 2 additions to 1 multiply + 1 add each in shared native IR; fallback unchanged. The release binary's size shrinks from 11,776 to 11,264 bytes. Broad affected regression 608 passed. C is not consistently slower; the meaningful result is automatic removal of redundant runtime work, with roughly 10–14% lower latency for three selected distributions and near-neutral fallback paths. Raw measurements and IR in `target/perf-probes/cfg-dispatch/`.
