# Perro-derived dense spatial query benchmark

This workload extracts the dense 2D positional scan in Perro's `perro_source/runtime_project/perro_runtime/benches/w14_transforms.rs` (`query_runtime_2d`, pinned commit `e0953ad0947f1f66f50d3ea3c49463de867b9d97`). It uses 20,000 nodes in a 200-column grid spaced four units apart, 64 mover origins spaced 312 IDs apart, a 16-unit inclusive box, and an optional alternating 0.5-unit movement after each query. Return the exact ordered slot IDs using an initialized reusable buffer. This is a **kernel extraction**, not a measurement of the complete Perro engine's node/arena, optional positions, type masks, transforms, or index/cache overhead. No ECS assumption.

The same C driver runs Hue Cranelift, Hue generated C, optimized Rust (ordinary checked indexing), and Rust with an explicitly justified unchecked output write. Rust FFI uses a `no_std`, `panic=abort` static library; no unwinding or allocator is involved in the query. All candidates are compiled at native CPU optimization and compared against an idiomatic optimized C implementation in the same process. Each program validates exact count, ordered IDs, and unchanged untouched output tail against an independent double-coordinate oracle before timing. Cases include all/no matches, inclusive boundaries, signed zero, infinity, NaN, deterministic quarter-unit random coordinates, static queries and interleaved movement. Inputs are selected so double subtraction produces equivalent inclusion decisions to the float subtraction in the runtime kernel. A separate C implementation is timed alongside each candidate, not treated as a universal constant across linkers/flags.

Run from PowerShell, after building the Hue CLI with the portable Windows toolchain:

```powershell
.\benchmarks\systems\perro_query\run-windows.ps1
```

Build all candidates before timing; each executable runs 5 pairs, alternating order, 20 frames each, reporting nanoseconds/frame (64 full scans) with hit totals. Override `-Hue`, `-Clang`, `-Output` as needed. The Rust cross-target `x86_64-pc-windows-gnu` must be installed. No benchmark or executable is checked in; this script generates them in `target/perf-probes/`.

## Verification and first baseline (Windows i9-9900K)

The original source exhausted the proof budget. Filter/compaction induction now proves the Hue body in five abstract states with 16 proved sites: `count <= i <= 20000`, checked selection and stores, no local trust or unchecked operations. The native caller still has the explicit FFI contract for initialized writable storage and valid origin; the C driver is outside the Hue proof. Ordinary verification rejects invalid counter progress, indexing and unsupported postconditions. The runtime branches and output writes remain.

Dec 28 baseline, matched median milliseconds per frame (stationary / moving):

| Candidate | Candidate | Paired C |
|---|---:|---:|
| Hue Cranelift | 2.683 / 2.712 | 0.687 / 0.688 |
| Hue C | 0.683 / 0.685 | 0.684 / 0.684 |
| Rust checked | 0.544 / 0.537 | 0.558 / 0.543 |
| Rust unchecked output | 0.691 / 0.687 | 0.556 / 0.546 |

All exact results agree (31,080 stationary and 27,920 moving hits over 20 frames). The unchecked Rust variant is slower here; the compiler generates different loops. This is not evidence that checks inherently speed up programs. The current Cranelift branch-heavy scan is about 4x slower than its matched C build; it is the next real-world optimization target. Rust and Hue paired C timings differ because driver compiler options/placement differ; compare pairwise and repeat measurements when changing code.

## Automatic packed-compaction candidate

Paired medians after direct boolean branch lowering and automatic fixed-record packed filter, same exact oracle:

| Candidate / comparison | Stationary (ms) | Moving (ms) |
|---|---:|---:|
| Initial Cranelift | 2.683 | 2.712 |
| Direct short-circuit branches | 1.381 | 1.395 |
| Automatic 4-lane packed filter, vs scalar C run | 0.352 | 0.354 |
| Paired idiomatic C in that run | 0.689 | 0.885 (noisy) |
| Automatic Hue, paired with expert SSE2 C | 0.366 | 0.363 |
| Expert C 4-lane intrinsics | 0.324 | 0.317 |
| Automatic Hue, paired with expert AVX2 C | 0.354 | 0.356 |
| Expert C 8-lane intrinsics | 0.182 | 0.184 |

The automatic filter is approximately 7.6x faster than the first Cranelift result and nearly 2x faster than the idiomatic scalar C loop, but it does **not** beat hand-tuned SIMD C. The 4-lane C result is about 13% faster; 8-lane C roughly 2x faster. The same source uses packed comparisons and only exact ordered selected-index stores, with no vector-padding output writes. Explicit intrinsic comparisons can be run on suitable hardware with `--c-define TUNED_C=4` or `--c-define TUNED_C=8` in the native Cranelift build command. AVX2 mode requires an AVX2 CPU.

## Grouped, short-circuit packed filter (Dec 28)

The same independently verified loop now scans sixteen positions per packed
group (four 128-bit vectors, not a fabricated 512-bit SIMD instruction).
It evaluates the first axis and skips the second axis when no lane passes,
combines the remaining masks, and writes selected IDs in ascending order.
An all-selected group writes exactly sixteen IDs as four packed stores;
no extra output elements are touched. Small scans retain the four-lane
path, and the remainder still uses exact scalar accesses. No FP
reassociation, extra trust, or changed eligibility constraints.

Five alternating process pairs (25 inner samples per workload), i9-9900K,
native target, paired tuned SSE2 C, same 20,000-node/64-query oracle:

| Grid workload | Before Hue (µs/frame) | After Hue | Paired tuned SSE2 C |
|---|---:|---:|---:|
| Stationary | 352.09 | 209.60 | 317.24 |
| Moving | 352.35 | 210.84 | 316.09 |

The dense `DENSE=1` configuration puts every node within the query box
(three alternating process pairs); each timed run selects 25,600,000 IDs.
Stationary Hue 1320.83 -> 439.59 µs, paired SSE2 C 1101.86 µs;
moving 1314.50 -> 441.58 µs, paired C 1103.31 µs. Exact counts, ordering,
the untouched output tail, and original floating edge cases are checked
before timing. This is a measured kernel improvement, not an engine-wide or
universal C performance claim. The native correctness test also checks
every 16-bit mask at extent 67 and all 16 group remainders across both
backends and profiles. For paired timings, build two compiler-generated
executables with identical driver defines, then use `paired.py --old OLD
--new NEW --pairs 5 --out results.json`. Use `--c-define DENSE=1` for the
dense case.

Against a separately compiled expert AVX2 C driver (`TUNED_C=8`), final
Hue medians were 204.54 / 203.85 µs stationary/moving; paired C
176.76 / 181.05 µs. The 128-bit grouped implementation is therefore
close but still about 13–16% slower than expert AVX2 C on this kernel.
