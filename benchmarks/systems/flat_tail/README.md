# Exact packed groups for short, uneven flat record batches

Generate five same-source benchmark projects with `python generate.py OUT`
from this directory. Build each directory in OUT with the old and new Hue
compiler (`hue build OUT/u32 --release --clean --backend cranelift
--target-cpu native --out old.exe`, likewise new.exe), then run
`python paired.py --old old.exe --new new.exe --out results.json`.
Use the same generated source and toolchain for both compiler builds.
The C benchmark reference remains the original direct expression; every
process validates the independent scalar oracle and exact repeated-map
outputs. Five alternating pairs, 25 samples per count and backend.

The flat pack-compatible DAG uses identical component expressions on
contiguous homogeneous records, so a 16-byte vector can consume one
complete 4-by-u32 record or two complete 2-by-u32 records. Use the minimum
whole-record group `lanes/gcd(lanes,width)` for the final packed loop;
keep the original large unroll and the original complex-DAG/non-flat loops.
No partial vector memory access or weakened bounds/alias check. The
2-3-4 width native tests exercise every count 0..67 and exact suffixes.

| Kernel / count | Before ns | After ns |
|---|---:|---:|
| u32x4 / 1 | 6.48 | 5.68 |
| u32x4 / 2 | 8.15 | 6.22 |
| u32x4 / 3 | 9.84 | 6.36 |
| u32x4 / 7 | 11.38 | 8.14 |
| u32x4 / 31 | 20.65 | 18.45 |
| u32x4 / 8192 | 3499.40 | 3508.60 |
| u32x2 / 2 | 6.22 | 4.84 |
| u32x2 / 3 | 7.18 | 5.76 |
| u32x2 / 9 | 6.96 | 7.45 |
| u64x4 / 9 | 12.94 | 11.56 |
| u64x4 / 8192 | 6467.22 | 6454.37 |

Small timings include call and loop overhead. Not all sizes improve;
absolute regressions at a few tiny sizes were below 1ns. Three-field f32
and f64 control maps retain their original group and show no material
paired regression (8192 normalized old/new 1.883/1.895 and 1.150/1.167).
No claim of C superiority, these are short-batch improvements versus prior
Hue. All paired raw samples retained in the local benchmark evidence.
