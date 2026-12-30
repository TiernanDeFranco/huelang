# Exact decimal formatting

The benchmark uses the same 2,048 deterministic IEEE bit patterns for each
width and compares every selected output byte before timing. The baseline is
commit ca53e71. The candidate preserves its exact round-trip decimal rendering,
but groups digits into base-10^9 limbs and batches powers of the radix. The
separate independent float-format oracle also checks 4,118 round trips and
capacity-refusal/sentinel cases.

Run on a packaged Windows checkout:

    python benchmarks/float_format/compare.py

The harness builds both implementations with the same bundled Clang -O2,
alternates timing order seven times and reports nanoseconds per formatting
call (not stdout or overall application time). On the Windows i9-9900K
development host, the measured medians were:

| Type | Previous ns | Batched ns | Speedup |
|---|---:|---:|---:|
| f64 | 135486.047 | 1409.998 | 96.09x |
| f32 | 3110.706 | 132.633 | 23.45x |

The benchmark does not compare against C's printf or Rust's shortest decimal
formatter; neither has the same formatting semantics as this implementation.
