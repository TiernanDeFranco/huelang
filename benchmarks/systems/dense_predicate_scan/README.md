# Dense predicate scan (Dec 29 Windows native)

32,508 initialized live values, 65,536 bucket capacity, 3,599 threshold scans.
All layouts contain exactly the same deterministic u64 key/value set, with
thresholds varying at each scan. The C ingress harness checks every sampled
threshold against the dense and sparse-bucket C kernels, zero length and all
or no matches, then measures five trials in alternating order using QPC.

The Hue count function is an ordinary read-only for-value loop, no manual SIMD
or local trust, verified symbolically in 5 states. The benchmark foreign export
has explicit initialized/readable pointer and length contracts. The harness
populates the layout directly, not via the production map: this is a scan-only
layout comparison, not full map insertion/lookup/deletion or an app benchmark.

Median ns/scan, before specialized Cranelift reduction lowering:
- Hue C backend dense ~8059.7 ns; optimized C dense ~8137.5 ns;
  old-layout C bucket scan ~191540.3 ns.
- Hue Cranelift dense ~71957.9 ns; C dense ~8125.1 ns;
  C bucket scan ~192390.0 ns.
- All checksums 58487420. This shows the dense layout advantage, but also that
  scalar Cranelift count lowering needs optimization versus equal C dense.
  No Rust or universal language speed claim.

Build (native Windows) hue build . --backend c --release and likewise
--backend cranelift, then execute. Preserve both output and timing receipts.

## Automatic Cranelift count reduction

The exact independently verified shared 64-bit slice + scalar compare,
unit count update and complete iterator CFG now lower to packed comparisons
and four independent vector accumulators, with an exact scalar tail. All
comparison operators and signed/unsigned extremes were tested, across 66 prefix
lengths including every tail, eight threshold values and 12 comparison types.
6,336 checks on each C and Cranelift dev/release (25,344 total), matching C truth.
No source runtime guards or annotations added. Alternative non-unit update
is not optimized.

Same benchmark, medians from five alternating-order QPC trials:
- Portable Cranelift dense ~22.16us after, vs ~71.96us before (3.25x).
- C dense ~8.46us and old-layout C bucket ~194.24us in paired vector runs.
- Rust -O actual HashMap values ~52.44us, dense Vec ~9.24us, same checksum;
  Rust HashMap capacity 57,344, so this is not an equal-storage comparison.
- Explicit native CPU target: Cranelift dense ~9.93us, paired native C dense
  ~4.27us, bucket ~24.76us. CPU target changes both compilers; not a comparison
  to their portable baselines. Portable CLIF still slower than equivalent
  dense C, and this is a scan-only benchmark, not whole-map performance.
- Generated machine IR contains 128-bit vector loads, comparisons, lane mask
  subtraction, scalar tail. Native baseline SSE2 unsigned 64 compare has a
  multi-instruction legalization sequence; further compact lowering possible.

Rust baseline: rustc -O rust.rs -o rust.exe; run it (the benchmark is independent
of the Hue compiler). C compiler and hardware settings matter.

## Portable packed unsigned compare refinement

The portable SSE2 ordered comparison now derives the unsigned borrow from
packed subtraction and bitwise operations, applying a sign-bit bias for
signed comparisons. Non-strict predicates count failures and subtract once
from the bulk length. SSE4.2-capable native targets retain direct compares.
Independent arithmetic oracle: 65,536 exhaustive 8-bit and 100,000 seeded
64-bit cases. All 6,336 native oracle cases pass on each portable and native
Cranelift release configuration; symbolic induction suite 11 passed, 1 ignored.
Five alternating-order trials: portable Cranelift 13.57us (1.63x versus
22.16us, 5.30x versus scalar), paired dense C 8.22us, sparse bucket C 193.70us.
Same checksum; this is a scan-only microbenchmark. Equal-layout C remains faster.
