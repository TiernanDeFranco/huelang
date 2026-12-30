# Systems benchmark evidence

## Store-owned generation history

Windows x64, 2026-12-27. Use `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_HUE.exe SCENARIO` with the same compiler for both trees. The 120
occupied-slot attempts use the same keys and component model. Extract
`model.hue`, `ops.hue` and both the keyed and occupied fixtures from
`692d2dc` for the baseline. The new store initializes eight extra u64
counters and a length and checks generation history on insert.

| Scenario | Proven obligations | Release C .text bytes | Release Cranelift .text bytes |
| --- | ---: | ---: | ---: |
| occupied-grid before | 363 | 5,814 | 7,750 |
| occupied-grid after | 382 | 5,910 | 7,846 |
| insert-grid | 376 | 6,438 | 8,470 |
| stale-grid | 377 | 5,942 | 9,462 |
| moves | 368 | 5,926 | 9,574 |
| grid | 363 | 6,022 | 9,478 |
| replay | 402 | 6,262 | 10,598 |

The occupied-slot driver grew by 96 code bytes on each backend. All
drivers exited zero and each matched its paired assertion-erased code
section byte for byte. The replay workload also tests stale direct
insertion and issues keys from the store. Its workload changed since
the prior checkpoint. These measurements do not establish runtime cost.

## Replay across mutable slice calls

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_HUE.exe replay`. The reuse driver proves 367 obligations over its
functions and dependencies. Erasing the three replay assertions leaves
360. Both variants run all 256 schedules and exit zero. The release
code sections matched byte for byte within each backend, 5,910 bytes
for C and 9,494 for Cranelift. Both retain the same source-level runtime
comparisons against the slot model. This comparison measures the cost
of the extra assertions, without claiming a runtime speedup.

Alternate 11 pairs of clean strict audits of the unchanged `a249975`
sparse example using staged debug compilers with identical std content.
Both proved 387 obligations. Median wall time was 65.65 vs 65.77 ms,
including 34.52 vs 34.73 ms verification. The updated reuse model alone
measured 138.75 ms wall and 108.76 ms verification. The earlier compiler
rejected the first new stored-cell assertion with HUE-M009. These debug
measurements are separate from the release compilation baselines below.

## Stored sparse generation counters

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_HUE.exe advance`. Keep the same local helper body and the same
128 offset-window trials plus exhaustion in each release build. Check
strict increase before comparing to the model. Both backends exited zero
for all variants.

| Variant | Proven obligations | Cranelift brif | C .text bytes | Cranelift .text bytes |
| --- | ---: | ---: | ---: | ---: |
| Caller assertion and helper contracts | 68 | 16 | 4,166 | 4,742 |
| Helper contracts only | 66 | 16 | 4,166 | 4,742 |
| Helper precondition only | 43 | 18 | 4,214 | 4,806 |

The first two code sections matched byte for byte within each backend.
All three Cranelift IR dumps had zero trap matches. The mismatch and
exhaustion branches implement requested refusal behavior. The results
measure generated code for the driver, without isolating helper latency.

## Exact optional arithmetic at the caller

Windows x64, 2026-12-27. Repeat the [generation comparison](#sparse-generation-boundaries)
with the current driver. It asserts both strict increase and the exact
successor. The previous compiler rejected the additional equality in
the driver and could not establish representability in the reuse model.
The new compiler proves 24 and 319 obligations respectively. The release
code with both assertions still matches the version with neither
assertion, 4,294 C bytes and 3,862 Cranelift bytes. The variant without
postconditions still has 4,342 and 3,926 bytes. The freestanding generation
driver again linked at 348 bytes. No boot test.

Alternate 11 pairs of clean strict audits on the unchanged `3c3955a`
sparse example (350 obligations) with the previous and current release
compilers. Median process wall time was 21.75 vs 21.80 ms and verification
6.20 vs 6.21 ms. During concurrent builds those medians were 33.26 vs
33.30 ms and 9.13 vs 10.46 ms. The updated reuse driver alone measured
44.20 ms wall and 28.82 ms verification on the repeat. No speed claim.

## Sparse generation boundaries

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE generations` at `b118bf6`. Extract the same local helper body for
each build. Run the first and last 256 increments and exhaustion. Compare
the full proof with a build omitting just the caller assertion and one
also omitting the helper's postconditions. All six programs exited zero.

| Variant | Obligations | C .text bytes | Cranelift .text bytes | Cranelift conditional branches |
| --- | --- | --- | --- | --- |
| Contract and caller assertion | 22 | 4,294 | 3,862 | 6 |
| Contract alone | 21 | 4,294 | 3,862 | 6 |
| Neither | 14 | 4,342 | 3,926 | 8 |

The first two rows matched byte for byte within each backend. Without
the helper guarantees, release Cranelift IR retained extra branches in
`step` and `main` for the present and exhausted outcomes. The maximum
test inside `next_generation` remained in every build. All three had
zero Cranelift traps. No exact instruction count is required.

On the unchanged `fcc8d75` example and its original std snapshot, 11
alternating release compiler pairs proved 340 obligations with clean
strict audits. Median verification was 12.51 vs 12.67 ms, wall time
47.63 vs 48.87 ms under concurrent builds. The new 256-schedule reuse
fixture with the updated std proved 317 obligations and measured 107.86 ms
verify and 139.32 ms wall. The workloads differ. These measurements
do not establish a speedup.

## Occupied slots at public insertion

Windows x64, 2026-12-27. Use `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE occupied` for an occupied slot, an out-of-range
slot and a subsequent live removal. Use `occupied-grid` for 40 trials
across four layouts and every live position. Each trial submits the
same, next and previous generations, checks the retained component,
and compares lengths, inverse entries and all live reads to the model.

| Case | Strict obligations with / without four assertions | C .text bytes | Cranelift .text bytes |
| --- | --- | --- | --- |
| occupied | 312 / 302 | 4,790 | 7,174 |
| occupied-grid | 363 / 353 | 5,814 | 7,750 |

All eight builds exited zero. The release code bytes matched within
each pair. The Cranelift observer kept two conditional branches, three
calls and no traps. The previous compiler rejected the refusal assertion
and both generic proofs. Strict verification now proves 279 obligations
for the occupied slot and 278 for the combined insertion caller.

Eleven alternating clean strict audit pairs on the unchanged `789ec95`
sparse example proved 340 obligations per run. Median verification was
11.61 vs 11.92 ms and wall time 107.22 vs 78.25 ms during concurrent
builds. The occupied fixture measured 9.90 ms verify and 130.38 ms wall.
These noisy timings do not establish a speed change.

## Sparse insertion across a public call

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE insert` for a successful append and occupied,
out-of-range and full-store rejections. Use `insert-grid` for four
layouts, each length from one through four and each live observer.
Across 40 trials this exercises 40 out-of-range requests, 80 occupied
requests at other slots and 40 requests at a fresh slot. The fresh
slot accepts 24 inserts and refuses 16 when full. The driver checks
the old rows against the model after each trial.

| Case | Strict obligations with / without three assertions | C .text bytes | Cranelift .text bytes |
| --- | --- | --- | --- |
| insert | 305 / 296 | 4,630 | 6,918 |
| insert-grid | 357 / 348 | 6,342 | 8,374 |

All eight builds ran with exit zero. Removing the inverse, key and
component assertions left the release code bytes identical within each
pair. The Cranelift observer had two conditional branches, three calls
and no traps. The generic caller proved 274 obligations. Both callers
failed at the inverse guarantee with the previous compiler, even with
the new length guarantees.

Compare release compilers with 11 alternating pairs of clean strict
audits while the test suites ran. On the unchanged 336-obligation
`de91cef` sparse example, median verification measured 10.26 vs 10.62 ms
and wall time 44.80 vs 39.35 ms. With the two new length postconditions
on both sides (340 obligations), verification measured 10.51 vs 10.64 ms
and wall time 35.66 vs 34.70 ms. The insertion fixture alone measured
8.37 ms verify and 33.00 ms wall. Concurrent load limits interpretation.

## Definite refusal and unrelated keys

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE stale` for older and newer generations, an invalid
slot and a missing row. Use `stale-grid` for four layouts, one to four
rows and every victim. Each of the 40 trials attempts stale removal,
observes the unchanged component, removes the live key and checks
the survivors. Compare with the same program omitting four assertions
about refusal, the inverse, the dense key and the component.

| Case | Strict obligations with / without assertions | C .text bytes | Cranelift .text bytes |
| --- | --- | --- | --- |
| stale | 322 / 312 | 4,886 | 7,750 |
| stale-grid | 354 / 344 | 5,846 | 9,350 |

All eight programs exited zero. Release code bytes matched within each
backend and scenario. The Cranelift observer retained three conditional
branches, three calls and no traps. The existing 24 moving and 56
stationary cases also passed on each backend.

The prior compiler rejected the new refusal, generic occupant and
unrelated-key proofs. The latter two now prove 275 and 319 obligations.
On the unchanged 336-obligation sparse example from `388cb52`, alternate
the two release CLIs for 11 pairs of clean strict audits. Median verify
time was 5.90 vs 5.89 ms and process wall time 22.81 vs 22.77 ms.
The stale fixture alone measured 5.33 ms verify and 21.23 ms wall.
Under concurrent builds the first comparison measured 11.70 vs 12.88 ms
verify and 200 vs 253 ms wall. No speedup claim.

## Moving sparse rows at a public call

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE moving` for two successive moves after a stale
request. Use `moves` for all 24 moving cases across four layouts and
two to four live rows. Each trial removes a row below the tail, checks
the value returned by the observer and reads every survivor against
the keyed model. The driver checks the trial count. Repeat with `grid`
for the 56 stationary cases.

The control retains the length and index proofs. It omits assertions
for the repaired inverse, key and component. Every executable exited
zero. Release PE code was byte-identical within each pair. The moving
observer's Cranelift IR retained five conditional branches with no trap.

| Workload | Proof / control obligations | C code bytes | Cranelift code bytes |
| --- | ---: | ---: | ---: |
| Two moves | 301 / 292 | 4,710 | 7,446 |
| 24 moves | 345 / 336 | 5,830 | 9,478 |
| 56 stationary | 340 / 331 | 5,926 | 9,382 |
| Refusal | 305 / 292 | 4,822 | 7,478 |

With the same std snapshot, the compiler from `e5b4978` rejected both
moving callers at the inverse assertion. The new compiler proved 301
obligations for the executable and 308 for the generic caller. Eleven
alternating clean pairs on the unmodified `e5b4978` sparse example
proved 336 obligations in both versions. Median verification was
11.39 ms before and 10.55 ms after, process wall time 70.80 and
61.78 ms. The moving executable fixture alone measured 8.66 ms
verification and 43.09 ms wall time. Concurrent suites were running,
so these figures do not establish a speedup.

## Stationary sparse rows at a public call

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE stationary`. Keep the index proof for the final read.
The three additional checks of the sparse inverse, dense key and
component raise the obligation count from 285 to 294. All four binaries
exited zero. Each backend produced byte-identical release PE code with
and without those assertions. Cranelift IR for the observer retained
four conditional branches and no trap.

| Backend | Image bytes | Code bytes |
| --- | ---: | ---: |
| C | 10,752 | 4,614 |
| Cranelift | 12,800 | 7,014 |

Use `grid` in place of `stationary` to run this same observer against
the [keyed model](../../tests/fixtures/std_stress_sparse_keyed.hue).
For four layouts and counts two through four, choose every victim and
every different observer below the old tail. There are 56 trials
(four times the sum of 1, 4 and 9). Check the returned component and
every surviving mapping after each call. Failure exits 39 and a wrong
trial count exits 40. Both backends passed with and without the extra
assertions (340 and 331 obligations). Code matched within each pair,
5,990 bytes for C and 9,382 for Cranelift.

The previous release compiler at `51c55f1` rejected the inverse assertion
on both the concrete and generic observers with HUE-M009. With the same
std snapshot the new compiler proved 294 and 283 obligations respectively.
For timed comparison use the unchanged sparse example from `51c55f1`
and the alternating eleven-pair clean procedure below. Both compilers
proved all 336 obligations. With regression tests running concurrently,
median verification went from 11.61 to 11.15 ms and process wall time
from 64.77 to 68.57 ms. The new stationary fixture alone measured
8.41 ms verification and 44.48 ms process wall time. Load varied, so
these numbers do not establish a performance change.
Repeating after the suites exited gave 10.93 and 10.66 ms verification,
44.94 and 42.85 ms wall time. The stationary fixture measured 10.72 ms
verification and 56.91 ms wall time in that run.

## Sparse refusal at a public call

Windows x64, 2026-12-27. Run `python -B benchmarks/systems/sparse_refusal.py
PATH_TO_RELEASE_HUE` with a staged compiler. Keep the length and index
proofs needed to return the observed component. Remove the inverse,
key and component assertions on refusal and the two shrink assertions
on success. Both programs verified with both deny flags (305 and 292
obligations respectively). All four executables exited zero. Release
PE `.text` was identical within each backend, including the existing
lookup and refusal branches.

| Backend | Image bytes | Code bytes |
| --- | ---: | ---: |
| C | 10,752 | 4,822 |
| Cranelift | 13,312 | 7,478 |

For a matched compiler comparison, extract `examples/sparse_store` from
`3479112` for both versions. Run eleven pairs of separate release processes
in alternating order with `verify main.hue --clean --audit --deny-trust
--deny-unchecked --timings --json`. Both proved 331 obligations. Median
verification time was 7.24 ms before and 6.46 ms after, process wall time
28.72 and 26.04 ms. The new refusal fixture alone measured 5.80 ms and
25.95 ms respectively over eleven runs. Concurrent test load varied.
These measurements do not establish a speedup.

## Earlier baseline

Windows x64, 2026-12-26. Compare debug builds at `23d240d` and `bca05f3`,
using the same archived `23d240d` std for both. The [capture](summary.json)
records SHA-256 identifiers, sample counts, all repetitions and exit codes.
Concurrent machine load and OS caches were uncontrolled. The sample shows
reuse and cost on two specific projects. It cannot establish a speedup.

## Verification

Use `verify examples/representative --assume-allocation-success --timings
--json --repeat 11`. Clean adds `--clean`. All 88 passes were conditional
on the requested allocation premise, with zero diagnostics and no foreign
dependency. Each clean pass missed 304 entries. Each warm command missed
304 on its first pass, followed by ten 304-hit passes. The median excludes
that initial warm-up pass. Wall time includes process launch and all eleven
passes. Peak working set is a sampled lower bound in MiB.

| Order | Compiler | Mode | Wall ms | Peak MiB | Median verify ms |
| --- | --- | --- | ---: | ---: | ---: |
| AB | before | clean | 1734.31 | 37.01 | 48.97 |
| AB | before | warm | 888.83 | 37.50 | 0.49 |
| AB | after | clean | 3467.23 | 36.72 | 56.79 |
| AB | after | warm | 911.74 | 37.35 | 0.51 |
| BA | after | clean | 1943.94 | 37.03 | 59.85 |
| BA | after | warm | 1271.28 | 37.60 | 0.54 |
| BA | before | clean | 2061.12 | 37.20 | 59.33 |
| BA | before | warm | 952.97 | 37.14 | 0.47 |

## Cranelift dev build and execution

Use `build examples/native_proofs --backend cranelift --proof-cache CACHE
--timings --json --out IMAGE`. Each compiler had its own fresh cache and a
second build with three proof hits. Neither build reused a linked image.
All four builds produced 458-byte objects and 54,784-byte executables.
All 20 child runs exited 0. Runtime is the median of five process launches
including startup. This small executable cannot isolate algorithm latency.

| Compiler | Cache | Build wall ms | Peak MiB | Verify ms | Startup and run ms |
| --- | --- | ---: | ---: | ---: | ---: |
| before | cold | 240.62 | 15.67 | 0.77 | 136.39 |
| before | warm | 293.52 | 15.33 | 0.03 | 130.69 |
| after | cold | 222.50 | 15.97 | 0.80 | 63.29 |
| after | warm | 172.15 | 15.32 | 0.03 | 93.98 |

## Does skipping proof remove an instruction?

Run `python benchmarks/systems/read_cost.py target/debug/hue.exe` with
the Windows tools available. The script compiles four versions of the
same four-element array read. Each binds the loaded value to a local and
returns it. The caller passes the last valid index. It checks the audit
status and executes both backend outputs in each profile. It compares
Cranelift IR and the executable's complete PE `.text` bytes against the
precondition version, excluding file headers and section padding.

| Reader | Audit | Cranelift conditional branches / traps | Release object bytes, C / Cranelift |
| --- | --- | ---: | ---: |
| Caller proves `i < 4` | VERIFIED | 0 / 0 | 1,178 / 304 |
| Body trusts `i < 4` | CONDITIONAL | 0 / 0 | 1,178 / 304 |
| One unchecked index | UNVERIFIED | 0 / 0 | 1,178 / 304 |
| Explicit `#check` | VERIFIED | 1 / 1 | 1,272 / 316 |

On Win64 all 16 executions exited zero. The first three variants had
byte-identical code within each backend and profile, and the same
Cranelift IR. A preliminary dev C run had an extra stack store and reload
in the unchecked version, which alone used a local binding. Matching the
binding across the four inputs resolved the difference. Keep the same
source shape in future comparisons. This is evidence about generated code
for this operation. It supplies no timing result for different algorithms.

## Overlapping byte moves

Windows x64, 2026-12-27. [Raw capture](range_copy/windows-x64.json).
Compare Cranelift release at `e3f9568` with `6a4f78d`, which adds the
[new lowering](../../docs/NATIVE_BUILD.md#overlapping-byte-moves).
Both use the same std and LLVM-MinGW package. For each run the
[C driver](range_copy/driver.c) first compares success and all 256 bytes
of a block for 4,096 triples of starts and counts, including zero, the
exact extent and `SIZE_MAX`.

Time the [Hue export](range_copy/main.hue) and a C wrapper with equivalent
bounds checks around `memmove`. Alternate one-byte right and left shifts.
Each sample uses QueryPerformanceCounter for 200,000 indirect calls.
Compare final buffers outside the timer. Each process runs one warm-up
and 12 timed samples per size, alternating wrapper order. Run processes
in before/after/after/before order. Medians below use 24 samples per
column in ns per call, including the wrapper and its checks.

| Bytes | Hue before | Hue after | C alongside before | C alongside after |
| ---: | ---: | ---: | ---: | ---: |
| 8 | 12.68 | 7.02 | 5.30 | 4.97 |
| 64 | 51.08 | 10.26 | 5.48 | 8.02 |
| 240 | 218.18 | 16.54 | 14.62 | 15.82 |

Build-reported object bytes fell from 5,570 to 5,546. Both executables
were 11,776 bytes. C timings varied. Scope this result to these in-cache
moves on this host. The driver has four audit sites for the native caller,
foreign contract, trusted call and C source. The std function retained
31 independent obligations. No new trust or unchecked sites in std.

Stage both compilers beside the same std and native tools. The
[script](range_copy/compare.py) rejects the wrong IR path, a changed
conditional site count or a failed comparison.

```powershell
python benchmarks/systems/range_copy/compare.py OLD_HUE.exe NEW_HUE.exe > moves.json
```

## Element contracts

Windows x86-64, 2026-12-27, checkout compiler through `005ae3f` with
dev debug information and incremental compilation disabled. Run
`python benchmarks/systems/element_cost.py PATH_TO_HUE.exe` with the
packaged native tools. The [script](element_cost.py) embeds the actual
generic helper definitions in two private copies of each stress program.
Both variants keep the same bodies, requirements and runtime comparisons.
Only the value postconditions differ. All four sources passed both deny
flags. The [capture](element_cost.windows-x64.json) includes source, IR
and PE code hashes and all verification samples.

| Workload | Contract | Median clean ms | Median warm ms | Warm hits |
| --- | --- | ---: | ---: | ---: |
| Get, copy, swap | Bounds | 34.9038 | 0.0763 | 12/12 |
| Get, copy, swap | Bounds + values | 42.4777 | 0.0913 | 12/12 |
| Dense removal | Bounds | 190.6201 | 0.0420 | 6/6 |
| Dense removal | Bounds + values | 168.5591 | 0.0497 | 6/6 |

Each median uses eleven verifier phase measurements. Warm runs exclude
the cache fill. Machine load varied and the variants ran sequentially.
These timings describe the observed costs and do not establish a speedup.

| Workload | C dev | C release | Cranelift dev | Cranelift release |
| --- | ---: | ---: | ---: | ---: |
| Get, copy, swap | 8,198 | 6,070 | 6,854 | 6,662 |
| Dense removal | 5,542 | 4,278 | 5,078 | 5,062 |

Entries are bytes of executable PE `.text`. All eight pairs were
byte-identical and all sixteen executables exited zero. Cranelift IR
matched within each pair of sources in each profile. The integer and
padded record bodies for all four helpers had no conditional branch,
trap, call or allocation. Unconditional jumps remain. These observations
apply to the inspected builds. They do not measure engine throughput.

Changing `clone::copy_at` also changed the digest of the reviewed
module. The `copy_within` implementation was unchanged. The
[recheck](range_copy/recheck-005ae3f.json) confirmed the release
`%Memmove` path, all 4,096 comparisons against the C driver, four
conditional sites, a 5,546-byte object and an 11,776-byte executable.
Median Hue/C ns over 12 paired samples were 5.21/3.82 at 8 bytes,
6.88/5.25 at 64 bytes and 12.29/11.00 at 240 bytes. This separate
workload checks the existing lowering after updating the reviewed digest.

## Slice write limits

Windows x86-64, 2026-12-27, checkout compiler through `1a66504`.
[Three-way capture](write_cost.windows-x64.json). The current
[element script](element_cost.py) keeps the same helper bodies and
preconditions for three versions of each workload. The first omits
the postconditions, the second adds `CopiedFrom`, and the third uses
the full stock clauses including `WritesOnly`. Each version passed
`--deny-trust --deny-unchecked`. The first two source hashes for each
case match the earlier [element comparison](element_cost.windows-x64.json).

| Workload | Clauses | Median clean ms | Median warm ms | Warm hits |
| --- | --- | ---: | ---: | ---: |
| Get, copy, swap | Bounds | 35.6363 | 0.0777 | 12/12 |
| Get, copy, swap | Bounds + values | 35.7407 | 0.0753 | 12/12 |
| Get, copy, swap | Bounds + values + writes | 29.1763 | 0.0747 | 12/12 |
| Dense removal | Bounds | 207.7032 | 0.0445 | 6/6 |
| Dense removal | Bounds + values | 237.4715 | 0.0578 | 6/6 |
| Dense removal | Bounds + values + writes | 253.3357 | 0.0408 | 6/6 |

Eleven samples per median after excluding the warm cache fill. The
executable comparison used C and Cranelift in dev and release. All 24
executables returned zero. Each of the eight workload, backend and
profile combinations had identical PE `.text` across the three versions.
Sizes match the preceding table. Cranelift IR matched in all four
workload and profile combinations. The helpers for both integer and
padded record payloads contained no conditional branches, traps, calls
or allocations. This demonstrates erasure for these operations.

The [separate byte-move recheck](range_copy/recheck-1a66504.json)
passed the C driver for all 4,096 cases and retained the reviewed
`%Memmove` path, 5,546-byte object, 11,776-byte executable and four
conditional sites. Hue/C medians in ns across 12 paired samples were
7.74/5.73 for 8 bytes, 10.27/8.08 for 64 and 18.76/17.59 for 240.

### Matched compiler runs

[Same workload and pinned std](writes-summary.json). Use the repeat
command below with compilers from `005ae3f` and `1a66504` and the std
from `23d240d`. The earlier compiler hash matches the archived element
capture. These runs isolate compiler changes on source both revisions
accept. The representative program assumes successful allocation.
Both compilers saw 304 cold misses and 304 warm hits. The verification
medians use 11 clean and 10 warm observations per order.

| Compiler | Clean AB / BA ms | Warm AB / BA ms | Sampled checker peak MiB | Dev cold / warm build ms |
| --- | ---: | ---: | ---: | ---: |
| `005ae3f` | 38.53 / 54.90 | 0.510 / 0.497 | 37.63–38.30 | 212.15 / 269.82 |
| `1a66504` | 45.05 / 63.40 | 0.503 / 0.469 | 37.58–38.54 | 181.98 / 180.30 |

Both cold medians increased. The change between runs of one compiler
was larger than the difference between compilers within each order.
Remeasure on a quiet host before attributing the difference. Peak working
set samples are lower bounds. Each build of `examples/native_proofs`
produced a 458-byte object and a 54,784-byte executable. Cold builds
had three misses, warm builds three hits. All 20 launches returned zero.
Build times include process startup and linking, with one sample per
compiler and cache state.

An earlier attempted comparison loaded the live bundled std despite
`HUE_STD_PATH`. The old compiler rejected the new clauses. The script
now rejects a portable installation pointing to a different std before
starting. Stage compiler copies beside the same `libexec` in a directory
without `hue-portable.json` to compare against a separate snapshot.

## Record contracts

Windows x86-64, 2026-12-27, compiler through `214ceea`.
Run [element_cost.py](element_cost.py) with the staged CLI. The
[capture](record-cost.windows-x64.json) includes all 32 executions,
source hashes, Cranelift IR hashes and PE code hashes. All six prior
variants have the same source hashes as the [write-limit comparison](write_cost.windows-x64.json).
Every run denied trust and unchecked reads. All 32 exited zero.

The first three dense variants use the same length-only method contracts
and vary the slice helper's guarantees. The fourth adds entry value and
write guarantees to the methods. The fifth is a manual control. Starting
from the third version, replace only the two comparisons of the removed
padded records with `false`. Keep the calls and integer model checks.

| Dense variant | Clean / warm verify ms | Cranelift `brif` | Dev C / Cranelift bytes | Release C / Cranelift bytes |
| --- | ---: | ---: | ---: | ---: |
| Bounds | 107.0374 / 0.0516 | 14 | 5542 / 5078 | 4278 / 5062 |
| Values | 120.3573 / 0.0685 | 14 | 5542 / 5078 | 4278 / 5062 |
| Values and writes | 108.2501 / 0.0648 | 14 | 5542 / 5078 | 4278 / 5062 |
| Record guarantees | 124.3543 / 0.0613 | 10 | 5382 / 4918 | 4230 / 4886 |
| Hand-folded control | 110.0066 / 0.0600 | 10 | 5382 / 4918 | 4230 / 4886 |

The first three variants matched each other byte for byte. The fourth
matched the manual control, both IR and full PE `.text` per backend and
profile. The four eliminated conditional branches came from short-circuit
comparisons in the caller. The two specializations each of push, remove
and swap removal had no conditional branch, trap or indirect call. Only
remove had a direct call to the slice helper. The unrelated get, copy and
swap workload retained the same emitted code across all three variants.
Each verification median uses eleven runs after excluding the initial
warm cache fill. The dense workload hit all six entries and the element
workload all twelve. The extra method proofs cost about 16 ms of clean
verification in this sample. We did not time the dense operations.

The [read recheck](record-read.windows-x64.json) uses [read_cost.py](read_cost.py).
The proof, trust and unchecked variants kept their distinct audit outcomes
and gave byte-identical PE code and identical Cranelift IR within each
profile. Only the explicit check retained a Cranelift branch and trap.
All 16 executions exited zero. Both scripts fail on unexpected code changes.

### Compiler comparison for record contracts

[Paired runs](record-summary.json) use the same `23d240d` std snapshot
and a representative project assuming successful allocation. Each clean
pass missed 304 proofs. Warm passes hit all 304 after the initial fill.
Verification medians use 11 clean and 10 warm observations per order.

| Compiler | Clean AB / BA ms | Warm AB / BA ms | Sampled checker peak MiB | Dev cold / warm build ms | Startup and run cold / warm ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| `1a66504` | 59.07 / 126.69 | 0.636 / 0.569 | 37.40–38.39 | 591.54 / 307.98 | 165.51 / 187.43 |
| `214ceea` | 80.37 / 90.21 | 0.649 / 0.680 | 37.56–38.67 | 536.99 / 393.81 | 226.47 / 99.52 |

Each native build produced a 458-byte object and a 54,784-byte executable.
All 20 launches exited zero. Launch medians include process startup. Each
build time is a single measurement. Cold verification changed direction
with order. Both warm medians rose slightly. Concurrent machine load and
OS caches were uncontrolled. Sampled peak memory is a lower bound.

## Paired columns

Compiler `ee502ea` on Windows x86-64. The [read probe](paired-read.windows-x64.json)
compared the same fixed-array load after proving the bound, trusting the
bound or bypassing that one bounds obligation. Those three programs had
different audit classifications but identical Cranelift IR and identical
PE `.text` bytes within each backend and profile. All three had zero
conditional branches and traps in the IR. An explicit `#check` kept one
branch and one trap. All 16 valid inputs exited zero.

| Read | Dev C / Cranelift bytes | Release C / Cranelift bytes |
| --- | ---: | ---: |
| Proof, trust or unchecked | 3,558 / 3,494 | 3,430 / 3,478 |
| Explicit check | 3,590 / 3,494 | 3,446 / 3,478 |

These are sizes of the complete code section. The checked Cranelift
section had different bytes even when its length happened to match.
This is evidence about emitted code for one operation. Bypassing the
proof saved no runtime work in that operation.

### Paired store code

[The extended harness](element_cost.py) puts the model, methods and
caller in one source file per variant. The control retains both prefix
invariants, the scalar length guarantees, the stock swap-removes and
all runtime comparisons. The second variant also proves both write
limits, copied values, selection remapping and caller assertions.

| Variant | Median clean / warm verification ms | Dev C / Cranelift bytes | Release C / Cranelift bytes |
| --- | ---: | ---: | ---: |
| Scalar control | 11.16 / 0.099 | 4,822 / 4,294 | 3,910 / 4,182 |
| Full contracts | 26.10 / 0.154 | 4,822 / 4,294 | 3,910 / 4,182 |

The [recorded hashes and samples](paired-cost.windows-x64.json) show
identical IR and code bytes within each profile and backend. Both versions
had all ten warm hits on each measured repetition. Stronger contracts
cost more verification time in this run. The simple read, append and two
specialized swap-removes emitted without conditional guards or calls.
The selection logic remains in the removal method. The harness executed
40 binaries across all variants of element, dense and paired workloads.
All exited zero. As before, the dense caller with full record contracts
matched the manually folded version.

Run `python benchmarks/systems/read_cost.py PATH_TO_HUE.exe` and
`python benchmarks/systems/element_cost.py PATH_TO_HUE.exe` with the
checkout CLI beside the matching native tools and std.

### Matched compiler runs

[Raw runs](paired-summary.json) used the same pinned `23d240d` std tree
and representative input with an explicit allocation-success assumption.
Each clean pass missed 304 proofs. Each warm pass after the initial fill
hit all 304. The table uses 11 clean and 10 warm observations per order.

| Compiler | Clean AB / BA ms | Warm AB / BA ms | Sampled checker peak MiB | Dev cold / warm build ms | Startup and run cold / warm ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| `214ceea` | 76.33 / 395.34 | 0.625 / 0.535 | 36.96–38.04 | 1,651.70 / 3,173.08 | 1,359.99 / 883.15 |
| `ee502ea` | 125.74 / 354.60 | 0.619 / 0.600 | 37.15–38.88 | 1,676.83 / 729.20 | 254.87 / 299.88 |

All four Cranelift builds produced a 458-byte object and 54,784-byte
executable. All 20 launches exited zero. Times include process startup
for builds and launches. Build times are single observations, launch
times are medians of five and sampled memory is a lower bound. The
machine was busy. Cold verification changed direction across run orders.
The timing variation precludes a claim about a speedup or regression.

## Sparse lookup and removal

Windows x86-64 at `a3a6ad3`, 2026-12-27. Run [element_cost.py](element_cost.py)
with a checkout-built CLI and its matching std. [Raw results](sparse-cost.windows-x64.json)
include source, IR and executable code hashes, all 11 cold and 11 warm
verification samples per input and every execution status. The checker
runs with trust and unchecked operations denied. Times are medians in ms.
Other work on the machine overlapped the tests. Compare code directly
and treat checking times as observations under load.

* The lookup control inlines the stock source in the 8,400-case test.
  Remove just its four `ens` clauses. Both versions validate both
  coordinates and both key fields at run time.
* The store control combines the three example modules in one file.
  Keep the stock lookup and swap removal contracts, every ordinary
  branch and the independent result comparison. Remove the insert and
  removal postconditions and all ten proof-only assertions across
  caller and methods.

| Workload | Control clean / warm | With guarantees clean / warm | Warm hits | Dev C / Cranelift code bytes | Release C / Cranelift code bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sparse lookup | 5.785 / 0.046 | 5.885 / 0.061 | 8/8 | 6,774 / 5,878 | 4,710 / 5,798 |
| Sparse store | 15.150 / 0.104 | 25.593 / 0.165 | 11/11 | 10,294 / 9,238 | 5,302 / 8,454 |

Both pairs had identical Cranelift IR and identical PE `.text` bytes
within each backend and profile. All 56 builds across the five cases
in the script exited zero. The dense case still matched the manually
folded caller. In the separate three-file example, Cranelift IR showed
four branches in lookup and one option branch in read. Each swap
removal was branch-free. The lookup, read and removal bodies had no
traps, indirect calls or allocator calls in either profile. Use
`hue ir examples/sparse_store --cranelift --release` to inspect.

Replaying [read_cost.py](read_cost.py) on the same compiler produced
[these 16 executions](sparse-read.windows-x64.json). All exited zero.
The proven, trusted and unchecked fixed-array loads had different
audit classifications and identical code within each backend and
profile. The explicit terminating check added one Cranelift branch
and one trap. Code identity answers the cost question for these
specific operations. It gives no throughput estimate for other APIs.

### Compiler comparison for sparse storage

The [matched runs](sparse-summary.json) use the same `23d240d` std
snapshot and representative project on each compiler. Allocation
success is an explicit assumption in this workload. Each cold pass
missed all 304 entries. Each measured warm pass hit all 304. Report
the median of 11 cold and 10 warm observations per order.

| Compiler | Clean AB / BA ms | Warm AB / BA ms | Sampled checker peak MiB | Dev cold / warm build ms | Startup and run cold / warm ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| `ee502ea` | 44.82 / 134.16 | 0.535 / 0.593 | 37.43–38.20 | 1,400.02 / 898.91 | 326.81 / 242.05 |
| `a3a6ad3` | 60.38 / 65.42 | 0.564 / 0.617 | 37.52–38.48 | 385.91 / 368.87 | 102.39 / 268.70 |

All four Cranelift builds of `examples/native_proofs` emitted a 458-byte
object and a 54,784-byte executable. Both warm builds reused three proofs.
All 20 launches exited zero. Build times are single observations. Each
runtime median includes process startup for five launches. Sampled memory
is a lower bound. Cold verification changed direction across run orders.
The variation prevents a conclusion about general compiler speed.

## Entry key write limits

Windows x64, `0957921`. The [element comparison](frame-cost.windows-x64.json)
held the executable statements and requirements fixed. For the sparse
store it erased the three method postcondition lists and nine local
assertions. Both controls still verify. Cranelift IR and each backend's
PE code section matched exactly within each profile.

| Store profile | C bytes | Cranelift bytes |
| --- | ---: | ---: |
| Dev | 10,374 | 9,286 |
| Release | 5,350 | 8,534 |

All 56 builds in the comparison ran successfully. The sparse store
with contracts took a median 52.29 ms to verify from scratch and
0.176 ms with 12 warm hits. Its control took 21.06 and 0.118 ms.
The method split since `a3a6ad3` is a separate change. The combined
store's release code grew 48 bytes in C and 80 in Cranelift. The
key wrapper calls the new method. The indexed method contains one
branch for the last-row case, two calls to branch-free swap removals
and no traps in either Cranelift profile. The [fixed-array comparison](frame-read.windows-x64.json)
again found identical code for proven, trusted and unchecked reads.
Only the explicit guard added a branch and trap in the Cranelift reader.

The [compiler comparison](frame-summary.json) kept the same pinned std
and allocation premise. All 304 cold entries missed and all 304 measured
warm entries hit on every pass.

| Compiler | Clean AB / BA ms | Warm AB / BA ms | Sampled checker peak MiB | Dev cold / warm build ms | Startup and run cold / warm ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| `a3a6ad3` | 45.10 / 46.69 | 0.579 / 0.491 | 37.10–38.51 | 198.28 / 164.05 | 93.84 / 70.18 |
| `0957921` | 44.91 / 52.47 | 0.717 / 0.674 | 37.68–38.36 | 146.37 / 124.37 | 58.85 / 82.56 |

Warm verification took longer in both orders in this sample. Cold
verification changed direction. Build timings are single observations.
Sampled memory gives a lower bound. All 20 launches of the 54,784-byte
Cranelift executable succeeded. Each build produced a 458-byte object.
Process startup is included, so these times cannot isolate removal cost.

## Instrumenting a real decoder

Run `python benchmarks/systems/codec_cost.py BEFORE.exe AFTER.exe` with
the same std sources and the updated DEFLATE fixture. The [Windows
x64 results](codec-cost.windows-x64.json) compare `0957921` and the
compiler with the new optional guards. All 60 launches returned zero.
Without instrumentation, Cranelift IR and PE code matched the previous
compiler byte for byte in each profile. The guarded builds reported
two declaration spans in `deflate.hue` and two Cranelift traps.

| Profile | Backend | Production code bytes | Instrumented code bytes |
| --- | --- | ---: | ---: |
| Dev | C | 85,862 | 85,974 |
| Dev | Cranelift | 82,070 | 82,118 |
| Release | C | 45,478 | 45,542 |
| Release | Cranelift | 55,046 | 55,094 |

Production and instrumented file sizes matched within each pair because
of section padding. Use the code section for this comparison. Each
recorded process time includes startup. System load varied substantially.
No throughput conclusion follows from these times.

## Removing by key

The [Windows x64 run](keyed-cost.windows-x64.json) of
[`element_cost.py`](element_cost.py) built and executed all 56 variants.
For the [sparse store](../../examples/sparse_store/), both variants keep
the new inverse check on the moving path. The control omits the three
method postcondition lists and nine local assertions. It still has to
prove the indexed removal preconditions. The original and control
matched byte for byte in Cranelift IR and in the PE code section for
each backend and profile.

| Store profile | C bytes | Cranelift bytes |
| --- | ---: | ---: |
| Dev | 10,390 | 9,254 |
| Release | 5,350 | 8,486 |

Eleven verification samples per mode gave medians of 86.47 ms clean
and 0.191 ms warm with the contracts, 28.27 and 0.148 ms for the
control. Both had 12 warm proof hits. Other tests ran concurrently.
Treat these as timings for this run only. The comparison isolates the
cost of the annotations. It does not time the collision check or the
separate observer proofs in the test suite.

## Repeat

Build both revisions with `cargo build --locked`, incremental compilation
and dev debug info disabled. Use the same packaged native tools for both.
Place each CLI beside its libexec and pass explicit paths from the project root.

```powershell
./benchmarks/systems/run.ps1 -BeforeCompiler PATH_A -AfterCompiler PATH_B -StdPath PATH_STD -BeforeLabel before-23d240d -AfterLabel after-bca05f3
```

The harness checks exit codes, checker status, cache counts and runtime
results. A new directory under ignored `runs/` holds stdout, stderr and
JSON. Use `-SummaryPath FILE` for a separate copy. Keep the pinned workload
for comparisons. Update the expected counts for a new std or workload.

## Persistent syntax

Windows x64 release, 15 alternating pairs of independent processes.
Run `python benchmarks/systems/syntax_cache.py NEW --baseline OLD --pairs 15`.
The prior portable compiler build starts with `7b7099807e83`, the new
one with `e34363b079b9`. Both report std digest prefix `0ed577c60f61`.
Each warms a separate shared directory and verifies a relocated copy.
The workload repeats the sparse model's row calculation under distinct
names. Each pair passed both deny flags with equal obligation counts and
zero warm proof misses. Syntax includes lexing, parsing and cache I/O.

| Source bytes | Proof hits | Median syntax ms, old → new | Median process ms, old → new |
| ---: | ---: | ---: | ---: |
| 7,436 | 33 | 0.65 → 0.64 | 26.19 → 29.89 |
| 59,560 | 257 | 4.21 → 4.17 | 76.36 → 76.07 |
| 149,032 | 641 | 10.09 → 8.30 | 160.91 → 149.72 |
| 238,528 | 1,025 | 16.38 → 12.39 | 230.11 → 223.51 |

Only the larger two modules hit the syntax cache. Their single cold
syntax samples increased from 13.56 to 20.47 ms and 15.45 to 29.27 ms.
The release compiler grew from 16,690,688 to 16,960,000 bytes. A second
15-pair comparison within the new compiler using local warm proofs as
the control also reduced syntax time but increased process medians on
both larger inputs. Local and shared proofs follow different cache paths.
These measurements do not establish a general build speedup.

## Persistent typed bodies

Windows x64 MSVC release. The control is `305ce33` (build `e34363b079b9`).
The candidate is build `15475e813bdf`. Both have the same bundled std
digest and syntax admission policy. Use separate shared caches and
relocated projects. Alternate execution order over 15 fresh process
pairs. Each warm sample checks all proof hits, zero proof misses,
the expected parser and typed hits, equal proof counts and both deny
flags. Type time includes admission, I/O and dependency checks.

```text
python benchmarks/systems/syntax_cache.py NEW --baseline OLD --baseline-syntax --pairs 15 --calls
python benchmarks/systems/syntax_cache.py NEW --baseline OLD --baseline-syntax --pairs 15
```

The first workload generates 16 generic identity calls per helper.
It isolates repeated type resolution. Each cold figure is one sample.
Warm figures are medians in milliseconds, control → candidate.

| Helpers | Typed hits | Cold type | Warm type | Warm process |
| ---: | ---: | ---: | ---: | ---: |
| 32 | 0 | 1.45 → 1.94 | 2.30 → 2.37 | 28.12 → 28.21 |
| 128 | 130 | 8.52 → 16.00 | 8.30 → 6.63 | 59.76 → 59.06 |
| 256 | 258 | 15.20 → 27.24 | 17.94 → 14.19 | 121.20 → 120.84 |
| 512 | 514 | 38.68 → 77.54 | 38.34 → 31.63 | 226.78 → 214.14 |

The second workload uses the sparse row arithmetic above. An earlier
prototype admitted all large modules and spent more time restoring these
simple bodies than lowering them. The final admission rule bypassed all
four. Warm type medians for 32, 256, 640 and 1,024 helpers were
1.20 → 1.24, 8.95 → 8.83, 22.04 → 24.71 and 38.13 → 43.50 ms.
A seven-pair repeat changed the direction at 640 (19.48 → 18.68 ms)
but still showed a cost at 1,024 (29.96 → 33.15 ms). Profile that
remaining difference before widening admission. The compiler grew from
16,960,000 to 17,336,832 bytes. No general end-to-end speedup is claimed.

## Lowering small scopes

Compared `0c12861` (build `15475e813bdf`) against `4d8a8fc375ab` on
Windows x64 MSVC release with the same std. Run both commands above
with `--baseline-typed --pairs 11` in place of `--baseline-syntax --pairs 15`.
Both compilers used the same syntax, typed and proof admission rules.
All warm samples had zero proof misses and matching obligation counts.

| Workload | Helpers | Median type ms, old → new | Median process ms, old → new |
| --- | ---: | ---: | ---: |
| Arithmetic | 32 | 0.75 → 0.74 | 19.90 → 19.00 |
| Arithmetic | 256 | 6.64 → 5.81 | 59.30 → 59.63 |
| Arithmetic | 640 | 17.42 → 16.09 | 146.68 → 159.44 |
| Arithmetic | 1,024 | 24.78 → 21.54 | 199.86 → 192.79 |
| Generic calls | 32 | 1.89 → 1.94 | 24.46 → 25.34 |
| Generic calls | 128 | 5.37 → 4.80 | 47.81 → 44.90 |
| Generic calls | 256 | 10.21 → 9.87 | 84.35 → 81.20 |
| Generic calls | 512 | 20.84 → 19.91 | 149.07 → 134.87 |

Arithmetic took the ordinary lowering path. The last three generic
cases reused typed bodies. Cold samples were mixed. The 512-helper
generic cold type phase went from 47.10 to 48.02 ms. This comparison
does not isolate disk publication cost or explain all process variation.

## Persistent pattern expansions

Windows x64 release, 11 alternating pairs per size against `09762e5`.
Run `syntax_cache.py HUE --patterns --pairs 11 --baseline OLD --baseline-typed`.
Each project repeats an expression macro with two captures and an exact
result contract. Seed separate shared directories and measure new processes
at a relocated path. Resolution includes snapshot I/O. Generated expressions
still contribute to parsing. All times in ms, baseline → cache.

| Sites | Cold resolve, one sample | Warm resolve median | Warm wall median | Warm pattern hits |
| ---: | ---: | ---: | ---: | ---: |
| 32 | 0.65 → 1.48 | 0.93 → 0.99 | 21.76 → 21.60 | 0 |
| 128 | 2.83 → 8.53 | 2.61 → 2.26 | 35.57 → 36.74 | 128 |
| 512 | 9.47 → 17.85 | 9.58 → 5.47 | 103.81 → 99.75 | 512 |
| 1,024 | 20.51 → 26.54 | 17.59 → 11.40 | 182.20 → 167.57 | 1,024 |

Every warm run reused all 33, 129, 513 or 1,025 proofs respectively.
The audit retained four proven obligations per site with both trust and
unchecked denied. No syntax or typed body hits. Cold publication adds
work and the 128-site process median regressed. The two larger cases
benefited on repeat runs. Machine load was uncontrolled. This workload
does not measure runtime speed or predict gains for other macro shapes.

## Shared std proof coordinates

Windows x64 release builds `d612b40c3213` → `780bb673546b` with the same std
snapshot `0ed577c60f61` (identity prefixes). Run `std_cache.py HUE --baseline OLD
--pairs 11`. Alternate compiler order and use a fresh cache per compiler
and pair. Seed application A, verify B with an extra function and helper
module, and run B again. Each invocation starts a new process. The mixed
case calls array access, swap removal, byte sizing and integer minimum.
Medians in ms. Wall includes process startup and audit output.

| Imports | Stage | Std hits | Verify | Cache | Wall |
| --- | --- | ---: | ---: | ---: | ---: |
| Array | A cold | 0 → 0 | 0.45 → 0.48 | 9.10 → 9.39 | 25.46 → 24.96 |
| Array | B new | 0 → 9 | 0.42 → 0.20 | 5.07 → 5.18 | 21.31 → 20.83 |
| Array | B repeat | 9 → 9 | 0.03 → 0.03 | 2.10 → 2.09 | 16.24 → 15.68 |
| Mixed | A cold | 0 → 0 | 1.69 → 1.69 | 9.31 → 9.67 | 28.46 → 29.48 |
| Mixed | B new | 0 → 21 | 1.73 → 0.32 | 5.93 → 5.90 | 25.05 → 24.60 |
| Mixed | B repeat | 21 → 21 | 0.05 → 0.05 | 3.04 → 2.97 | 18.68 → 18.79 |

Both compilers verified 9 and 48 audited obligations respectively with
trust and unchecked denied. On B's first run the new compiler checked
all three application functions afresh. Repeating B missed no proofs on
either compiler. Normalizing the library and publishing proofs adds work
on cold builds. The measured wall changes are small and sensitive to
host load. These data support a reduction in verification work on B.

## Shared proof publication

Windows x64 release builds `780bb673546b` → `6e59fc823633`, same std
`0ed577c60f61` (identity prefixes). Run `proof_publication.py HUE
--baseline OLD --pairs 11`. Each pair starts from an empty directory
or a copy of a snapshot containing 1,025 unrelated proofs generated
from the keyed removal row helper and an entry function. Alternate
compiler order. Use separate processes for the sparse store's first
verification, repeat, one changed return code and undo. The timer
includes process startup and audit output. Query the Windows peak
working set via GetProcessMemoryInfo on the completed process handle.

| Prior proofs | Stage | Cache ms | Wall ms | Peak working set MiB |
| ---: | --- | ---: | ---: | ---: |
| 0 | First | 32.93 → 32.28 | 63.18 → 60.04 | 10.45 → 10.43 |
| 0 | Repeat | 3.17 → 2.14 | 19.56 → 19.87 | 9.91 → 9.78 |
| 0 | Edit | 14.69 → 14.04 | 35.03 → 35.06 | 10.53 → 10.63 |
| 0 | Undo | 3.36 → 2.27 | 21.81 → 20.06 | 9.95 → 9.77 |
| 1,025 | First | 53.49 → 53.18 | 80.10 → 80.09 | 11.07 → 10.84 |
| 1,025 | Repeat | 15.14 → 6.35 | 33.09 → 23.72 | 10.30 → 9.86 |
| 1,025 | Edit | 29.64 → 28.17 | 50.85 → 49.02 | 11.14 → 10.75 |
| 1,025 | Undo | 15.23 → 6.59 | 33.72 → 24.81 | 10.28 → 9.88 |

All values are medians. All 176 measured checks proved 331 audited
obligations with trust and unchecked denied. Both compilers missed
12 proofs on first use and one after the edit. Repeat and undo hit
all 12, wrote zero proofs and retained unrelated entries. Repeat kept
identical snapshot bytes. The clearest benefit was avoiding repeat work
on the larger snapshot. Small snapshot wall times varied. Cold runs
still create lock files and flush new data. No runtime speed claim.

## Fully reachable scene-module build scaling (Windows)

Release host compiler 8631032, Cranelift release, eight-job budget, three fresh trials per size. Unlike the earlier mostly-dead module fixture, all 17 functions per module are invoked by the exact native oracle, and all proofs pass with trust and unchecked denied. Every trial has independent source trees and an isolated shared cache. Same-length and length-changing edits keep the observed binary result; undo and relocated checkout verified all cache hits. Wall time includes process/startup, verification, code generation, linking. Run:

    python benchmarks/systems/scene_build_scale.py --cli target/release/hue.exe --sizes 16,64,256 --trials 3

| Fully reachable functions | Clean ms | Cold cache ms | Warm ms | Cross-checkout ms | Same-length edit ms | Length edit ms | Native codegen clean ms | Warm cache phase ms | Shared cache first-build bytes |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 273 | 127.72 | 139.28 | 92.26 | 114.18 | 137.03 | 141.75 | 26.79 | 8.48 | 192793 |
| 1089 | 270.80 | 318.04 | 178.41 | 219.04 | 318.45 | 318.66 | 102.05 | 31.08 | 773215 |
| 4353 | 859.65 | 1031.10 | 501.81 | 641.78 | 1067.44 | 1055.31 | 417.08 | 120.34 | 3144627 |

All 4353 proofs reused on warm/cross-checkout/undo, 1 missed after same-length edit, 18 missed after length edit. Warm verify 2.86ms vs clean 26.19ms; machine codegen skipped entirely. Output 593920 bytes; both edits grow shared cache to 4640187 bytes because separate whole native objects are retained. Edit path still recompiles whole native object; at 4353 functions the native emission phase is the dominant clean/edit hotspot, not the 18 proof misses. Prioritize bounded parallel Cranelift context compilation with deterministic sequential object definition and exact relocation handling; assess per-function machine-code reuse after. Do not drop proof identity or linked tool content merely to improve timings. Synthetic audited scene functions, not whole game build or cross-platform claim.

## Parallel Cranelift native compilation

Matched five alternating clean-build samples per worker mode and size using
the scene fixture above and two release compiler binaries on Windows x64.
All exact native oracles passed, with equal executable byte sizes.

| Functions | Previous 8-job wall ms | Parallel 8-job wall ms | Parallel 16-job wall ms | Previous codegen ms | Parallel 16-job codegen ms | Previous peak MiB | Parallel 16-job peak MiB |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 273 | 118.41 | 100.45 | 101.95 | 26.57 | 11.56 | 19.37 | 23.56 |
| 1089 | 271.14 | 189.66 | 189.88 | 104.07 | 29.14 | 45.76 | 52.74 |
| 4353 | 856.82 | 540.41 | 509.62 | 410.58 | 87.72 | 148.75 | 161.06 |

Large case is 40.5% faster wall, 4.68x faster machine-code generation, at
8.3% higher compiler peak working set. Native code/relocations are exact in
the 160-function structural fixture. Lowering remains serial, batches are
bounded by function count and IR instruction/value volume, oversized bodies
are compiled alone, and object definitions preserve source order. Jobs=1
retains the original serial path. The whole object cache remains reusable
across job counts. To reproduce after scene_build_scale.py:

    python benchmarks/systems/parallel_codegen_scale.py --root PATH_FROM_SCENE_RUN --baseline OLD_HUE --candidate NEW_HUE


## Per-function Cranelift machine-code reuse

Three fresh paired trials per scene size/variant, release compiler, 16 workers,
exact native oracle and trust/unchecked denied audit. Unique kernels use distinct
constants, repeated kernels reuse shapes. Changed arithmetic grouping preserves
the fixture result while invalidating the whole object. Upstream stencil reuse
does not count the whole-object hit as a function hit.

| Kernels | Functions | Previous cold ms | Stencils cold ms | Previous edit ms | Stencils edit ms | Previous edit codegen ms | Stencils edit codegen ms | Edit native hits / misses |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Unique | 1089 | 247.38 | 255.25 | 253.74 | 232.41 | 30.76 | 6.10 | 1089 / 1 |
| Unique | 4353 | 722.94 | 725.52 | 742.49 | 671.99 | 86.90 | 19.08 | 4353 / 1 |
| Repeated | 1089 | 251.68 | 233.37 | 251.92 | 227.79 | 28.63 | 6.11 | 1089 / 1 |
| Repeated | 4353 | 700.44 | 648.12 | 732.63 | 670.16 | 85.44 | 19.03 | 4353 / 1 |

The large distinct fixture had no intra-build cold stencil hits and was
essentially flat on cold wall time. The large repeated fixture reused 3951
stencils within its cold native build. A one-body edit reused every stencil but
one, cutting native codegen by 4.55x and wall by 9.5% on the 4353-function
distinct workload. The remaining wall time is largely frontend/proof cache
work and linking. Distinct fixture cold shared disk 3.15→4.34 MB;
repeated 3.14→3.18 MB. Distinct edited peak compiler working set
161.57→156.40 MiB, repeated 160.73→153.40 MiB. Whole-object cache still skips
native generation and stencil I/O entirely; output oracle remains exact.
These are synthetic scene workloads, not full engine builds.

    python benchmarks/systems/incremental_stencil_scale.py --baseline PREVIOUS_HUE --candidate NEW_HUE --sizes 64 256 --pairs 3

## Independent body-lowering parallelism

Three interleaved release compiler pairs, Windows x64, eight workers,
fully reachable strict scene kernels with unique constants. Both modes
audit with trust/unchecked denied, exercise every native result, and
check warm/cross-checkout/undo proof and whole-object hits. The parallel
path is admitted only for one-shot projects with at least 256 source
functions, no existing body restore batch and no staged generic worklist.
Signatures and records are resolved first; body workers read the same
immutable data, report local diagnostics in canonical order, and the
ordinary proof verification remains mandatory.

| Functions | Old clean ms | New clean ms | Old warm ms | New warm ms | Old clean type ms | New clean type ms |
|---:|---:|---:|---:|---:|---:|---:|
| 273 | 116.70 | 108.60 | 108.53 | 99.46 | 4.32 | 3.19 |
| 1089 | 206.16 | 196.44 | 183.20 | 177.41 | 16.60 | 9.56 |
| 4353 | 550.96 | 499.77 | 506.56 | 466.26 | 63.73 | 30.34 |

The 4353-function case uses 9.3% less clean wall time and 8.0% less warm
wall time; warm body/type phase falls 63.88 to 29.65 ms. Edited wall
685.25 to 654.18 ms. Clean peak working set increased from 165.3 to
169.0 decimal MB (2.2%). Native code and cache behavior were equivalent;
these are synthetic compiler workloads, not engine runtime speedups.

## Bounded parallel native IR copies

Three alternating pairs with 8 workers, exact native oracles and warm
proof/native object hits. Precloning does not optimize or verify anything;
every body still passes normal planning and code generation. A conservative
reachable-closure gate (512..16,384 functions, at least 75% density,
bounded aggregate IR size proxy) avoids cloning sparse or extremely large
projects. Machine text and relocation tests match serial and parallel modes.

| Functions | Old clean ms | New clean ms | Old warm ms | New warm ms | Old clean plan ms | New clean plan ms |
|---:|---:|---:|---:|---:|---:|---:|
| 1089 | 210.21 | 192.58 | 175.82 | 171.00 | 11.02 | 8.27 |
| 4353 | 517.14 | 487.99 | 488.44 | 461.51 | 45.62 | 29.64 |

The largest case uses 35% less clean native-planning time, 5.6% less
end-to-end clean wall time, and 5.5% less warm wall time. Warm planning
43.00 to 30.00 ms; edited wall 673.99 to 643.91 ms. Clean peak working
set 168.9 to 173.4 decimal MB (+2.7%). Cold cache wall times essentially
flat; not a runtime speedup or general application promise.

## Parallel exact proof fingerprints

Three alternating release pairs with 8 workers, same proof-key inputs,
same native oracle output, no trust/unchecked, and zero warm/relocated/undo
proof misses. Each wide dependency layer computes independent fingerprints
with up to 8 scratch buffers; serial lookup, policy, and report publication
remain in original order. Smaller layers stay serial.

| Functions | Old warm ms | New warm ms | Old warm proof-cache ms | New warm proof-cache ms | Old edited ms | New edited ms |
|---:|---:|---:|---:|---:|---:|---:|
| 1089 | 173.77 | 163.38 | 28.79 | 21.24 | 231.31 | 213.14 |
| 4353 | 465.34 | 405.20 | 115.94 | 56.88 | 650.31 | 583.52 |

The largest case saves 50.9% of warm proof-cache time, 12.9% of full
warm wall time, and 10.3% of edited wall time. Cold builds 703.97 to
658.41 ms; warm peak working set 155.65 to 156.92 decimal MB (+0.8%).
Clean/no-cache builds are essentially unchanged on the large case; no
claims of improved runtime. Cross-worker tests cover source-relative
rebasing, absolute/callee keys, edit/undo and invalid contract rejection.

## Versioned full-digest snapshot integrity

The cache-open profile over five warm 4,353-function builds measured a
2.405 MB proof snapshot: 2.05 ms read, 2.48 ms outer JSON scan,
8.92 ms SHA-256 integrity hash and 8.76 ms entry-map decode (medians).
Schema v4 uses full 256-bit BLAKE3 for the same exact entry payload;
v1/v2 normalized SHA-256 and v3 exact-byte SHA-256 remain recognized
for inspection and re-verification. No change to proof-key derivation,
proof admission, policy, or the bounded atomic publication protocol.

| Functions | Old warm ms | New warm ms | Old warm cache ms | New warm cache ms | Old edited ms | New edited ms |
|---:|---:|---:|---:|---:|---:|---:|
| 1089 | 176.59 | 164.12 | 23.05 | 18.95 | 224.95 | 214.81 |
| 4353 | 419.50 | 397.96 | 58.48 | 47.87 | 604.70 | 556.73 |

Three alternating release pairs, 8 jobs, unchanged native oracle,
proof policy and complete warm/relocated/undo hits. Large warm cache time
drops 18.1%, full warm wall time 5.1%, and edited wall time 7.9%. Peak warm
working set 156.5 to 155.9 MB. Clean builds essentially unchanged;
the new schema causes a one-time cache rebuild, not application changes.

## Versioned full-digest proof-input fingerprints

The typed proof-input seed, shared layout and std domains are versioned
for full 256-bit BLAKE3. The exact existing derived hash stream,
dependency summaries, configuration, relative and absolute fallback,
independent proof admission and policy are unchanged. Cache rebuild is
required once across compiler versions; no runtime behavior changes.

| Functions | Old warm ms | New warm ms | Old warm cache ms | New warm cache ms | Old edited ms | New edited ms |
|---:|---:|---:|---:|---:|---:|---:|
| 273 | 99.25 | 93.53 | 5.89 | 4.30 | 123.89 | 111.41 |
| 1089 | 167.74 | 153.69 | 19.65 | 12.49 | 218.34 | 201.87 |
| 4353 | 396.60 | 393.69 | 47.93 | 37.79 | 583.07 | 560.38 |

Three alternating release pairs at 8 jobs, independent proof and native
execution gates, complete warm/relocated/undo hits. Largest warm cache
time drops 21.2%, but full warm wall time is effectively flat; cold
builds 657.00 to 623.59 ms (5.1%) and edited 3.9% lower. Medium warm
wall improves 8.4%. Large clean and peak memory essentially flat.

## In-place packed record maps

The independently verified synthetic Vec3 integration in
inplace_integrate/ uses the destination's current record as an operand
and retains the full-view Disjoint contract for any separate reader.
The packed paths accept either read order, preserve original expression
order, and read exactly the current element before writes.

| Vectors | Old Cranelift us | New Cranelift us | Paired C us |
|---:|---:|---:|---:|
| 256 | 0.43995 | 0.07545 | 0.03395 |
| 2048 | 3.48900 | 0.89545 | 0.50725 |
| 8192 | 14.20815 | 3.71790 | 1.96460 |

Five alternating native process pairs, same exact scalar oracle, 3.82x
faster at 8,192 (still 1.89x C time). Checked Rust and Hue C same-driver
runs also pass. Previous interpolation/rotation paths have no material
regression. See the benchmark README for scope and full verification matrix.

## Strict packed record division

The verified perspective_divide benchmark extracts the pretransformed
clip.xyz / clip.w operation, not the full renderer. SIMD division
retains exact IEEE operation order, native fdiv without approximate
reciprocals, and all existing independently verified memory/effect gates.

| Vertices | Old Cranelift us | New Cranelift us | Paired C us |
|---:|---:|---:|---:|
| 256 | 0.55135 | 0.32625 | 0.36685 |
| 2048 | 4.43325 | 2.60225 | 2.94960 |
| 8192 | 18.11365 | 10.66870 | 11.92570 |

Five alternating native process pairs, same exact oracle. New kernel
takes 41.1% less time than old Cranelift and 10.5% less than this paired
optimized C kernel. Checked Rust was faster at 7.508 us in its separate
same-driver run. See perspective_divide README for scope and tests.

## Native-width double-precision record maps

The verified record map uses the actual homogeneous f32/f64 element
width, native 128-bit group (four f32 or two f64), exact byte strides
and scalar tails. Existing f32 semantics are unchanged. The double_blend
synthetic in-place f64 interpolation benchmark uses the strict scalar
oracle and same reviewed C bridge.

| Vectors | Old Cranelift us | New Cranelift us | Paired C us |
|---:|---:|---:|---:|
| 256 | 0.49970 | 0.15565 | 0.09695 |
| 2048 | 4.57900 | 1.70890 | 1.44655 |
| 8192 | 19.40155 | 9.35240 | 8.09985 |

Five matched alternating native pairs, exact oracle every run. New
8,192 kernel takes 51.8% less time than the old one, still 15.5% slower
than paired C. f32 interpolation, in-place integration and perspective
division have effectively unchanged paired ratios. See double_blend for
checked Rust and test details.

## Packed unsigned record bitwise operations

Conservatively verified u32 record maps now use I32X4 AND, OR and XOR,
with exact bit-preserving permutations and current-index reads/stores.
The record_bitmask benchmark is a synthetic packed-flags update;
the optimized C comparator spells out the direct operation to avoid the
foreign C compiler profile's intentional no-inline setting.

| Records | Old Cranelift us | New Cranelift us | Paired C us |
|---:|---:|---:|---:|
| 256 | 1.295802 | 0.091204 | 0.057321 |
| 2048 | 10.506297 | 0.718491 | 0.429435 |
| 8192 | 41.686407 | 3.602999 | 2.223088 |

Five alternating native process pairs, 11.57x speedup at 8,192, remaining
1.62x C runtime. Checked Rust and Hue C independently pass the exact
same oracle. No material regression on prior f32/f64 map kernels.

## Packed checked unsigned record arithmetic and fixed shifts

Record maps independently proved by the existing symbolic verifier may
also use u32 add/subtract/multiply and constant shifts 0..31. No unchecked
arithmetic, dynamic shifts, signed or division operations are added. Exact
quantized channel benchmark (synthetic): 8192 records 43.3520 -> 4.8057 us,
9.02x; paired C 2.3529 us, still 2.04x slower. Same-driver Hue C 2.182 us,
checked Rust 2.234 us. Smaller 256/2048 records 1.3510 -> .1426 us and
10.9396 -> 1.1682 us. All independent exact oracles pass; see record_unorm.

## Packed unsigned 64-bit record maps

The same exact type/memory proof and no-effect gates support u64 I64X2
bitwise operations, proved add/subtract and constant shifts 0..63.
Type-preserving shuffles handle 2--4 homogeneous fields, including mixed
record widths. General u64 multiply/dynamic shifts remain scalar.
Synthetic four-word flag update: 8192 records 25.8844 -> 6.8299 us (3.79x),
paired C 4.6176 us; separate checked Rust 4.028 us, Hue C 4.829 us.
256/2048 0.7605 -> .1695 us and 6.1222 -> 1.5795 us. All exact oracles pass;
prior floating and u32 paired ratios materially unchanged. See record_mask64.

## Flat packed record short batches and exact tails

Use the minimum complete-record group for flat equivalent component DAGs,
without changing the large-batch unroll or non-flat / complex paths.
Native paired u32 four-word flag updates: 2 records 8.15 -> 6.22 ns;
3 records 9.84 -> 6.36 ns (1.55x); 7 records 11.38 -> 8.14 ns. 31 records
20.65 -> 18.45 ns; 8192 3.4994 -> 3.5086 us (unchanged). Two-word u32
2 records 6.22 -> 4.84 ns; 3 records 7.18 -> 5.76 ns; 9 records slight
regression 6.96 -> 7.45 ns. U64 four-word 9 records 12.94 -> 11.56 ns;
8192 essentially unchanged. Three-field floating negative control ratios
unchanged. All exact benchmarks validate C and scalar reference; see flat_tail.

## Packed byte and 16-bit record flags

The exact flat-component DAG matcher now covers u8/u16 homogeneous records,
with exact I8X16/I16X8 loads/stores, no transposition, and verified scalar
remainder. U8 uses bitwise/add/subtract; u16 additionally admits proved
multiply and fixed shifts 0..15. Unadmitted operations stay scalar.

| 8192-record synthetic flag update | Old Cranelift us | New Cranelift us | Paired C us |
|---|---:|---:|---:|
| Four u8 fields | 47.430485 | .719040 | .431434 |
| Four u16 fields | 47.199250 | 1.734983 | 1.076912 |

65.96x and 27.20x improvement respectively; still 1.67x/1.61x paired C.
Separate same-driver Hue C and checked Rust .424838/.424938 us and
1.198451/1.172564 us. All independent exact oracles pass; prior f32/f64,
u32/u64 matched short/large timing ratios essentially unchanged.
See record_mask8/record_mask16 for reproducible fixtures.

## Native object cache key hashing: preserve exact stream, batch writes

After the SIMD expansion, matched three-pair optimized-release compiler
measurements on the 4,353-function unique scene graph showed warm builds
393.91 -> 381.57ms; clean 502.33 -> 492.15ms, edited 544.16 -> 544.59ms.
All independently checked proof obligations, executable oracles and native
cache hits passed. Added timing for native object-key hashing, lookup and
publication to the native JSON report. Hashing was 67.248ms on the 4353
warm case, lookup 1.032ms; neither compilation nor linking was responsible
for that hashing cost.

The buffered Key retains the exact byte stream consumed by BLAKE3, without
changing the hash inputs, schema or key framing. 8KiB fixed stack buffer,
large blocks bypass it and flush is ordered; `finish()` clones and hashes
pending bytes without mutation. No key input or verification gate removed.

Matched three alternating optimized release compiler pairs:

| Functions | Warm old wall ms | Warm new wall ms | Key old ms | Key new ms |
|---:|---:|---:|---:|---:|
| 273 | 94.35 | 91.84 | 4.13 | 1.75 |
| 1089 | 164.04 | 148.16 | 17.22 | 8.06 |
| 4353 | 381.89 | 346.43 | 65.54 | 34.22 |

4353: cold 629.46 -> 571.02ms, undo 387.99 -> 350.22ms; edited
530.25 -> 526.98ms (essentially flat) and clean 495.16 -> 500.06ms (no
material difference). Peak warm process working set 156.43 -> 156.18MB;
cache footprint 4.339444 -> 4.339569MB. All independently verified
programs, native cache hits and runnable output oracles passed. Relocation
wall time varied; the key itself improved 66.08 -> 31.80ms on the large
relocated case. This is not a whole-program optimization or skipped check.

Reproduce using incremental_stencil_scale.py with the same two packaged
compiler builds, --sizes 16 64 256 --variants unique --jobs 8 --pairs 3.
Its JSON now records the new key, lookup and publication timings separately
from codegen, optimization, linking and wall time. Keep the actual toolchain
and exact source fixture constant.
Object cache key/lookup/publication are subcomponents of the existing
emission residual, not additional independent wall-clock phases.

## Installed standard library growth and unreachable native code

Independent Windows packaged-layout experiment (legacy portable manifest,
compiler and bundled tools copied/linked into disposable fixture roots),
not a modification to the actual standard library. The installed compiler
lazily discovers shipped namespace modules. Add 1, 128 and 1,024 synthetic
modules of 16 simple checked functions each (up to 16,384 functions present
on disk); the app imports either the ordinary array helper, or one function
from the synthetic module. Separately import one module containing 1,024
or 4,096 defined functions. All fixtures independently verified with
`--deny-trust --deny-unchecked` before building; clean/cold/warm outputs all
execute correctly, no proof-cache misses or native object misses on warm.
Three alternating fixture-order trials; native `functions` and image sizes
are constant across every case, 2 reachable functions and 9,216 bytes.

| Added std content / app | Checked functions | Clean wall ms | Warm wall ms | Warm cache bytes |
|---|---:|---:|---:|---:|
| 1 module, unused | 10 | 62.71 | 60.08 | 6,041 |
| 128 modules, unused | 10 | 61.58 | 59.80 | 6,041 |
| 1,024 modules, unused | 10 | 66.90 | 61.12 | 6,041 |
| 1 module, selected | 17 | 61.94 | 62.56 | 7,091 |
| 1,024 modules, selected | 17 | 62.77 | 65.93 | 7,091 |
| One selected 1,024-function module | 1,025 | 77.88 | 81.44 | 378,002 |
| One selected 4,096-function module | 4,097 | 120.36 | 140.13 | 2,259,564 |

When not imported, even a 4,096-function module has no verification or
object cost: 10 checked functions, 58.98ms warm, 6,041 cache bytes. Directory
discovery grows from ~1.03 to ~2.05ms on 1,024 files. Imported modules are
fully checked; native dead-code elimination keeps output constant but the
large imported module's type/proof/cache processing grows. Warm parse
cache cuts parse 9.55 -> .079ms for the 4,096-function module; warm proof
cache overhead 30.30ms, type 14.04ms, object key 5.72ms. The warm build is
slower than clean here despite all cache hits, a meaningful remaining
optimization target. A large standard library should therefore be
fine-grained rather than monolithic. Unknown external std replacements
use full source discovery to find implicit implementation providers;
measure their cost separately, don't weaken that resolver guarantee.

Reproduce with `python benchmarks/systems/std_growth.py --cli
PATH_TO_RELEASE_HUE --packaged --pairs 3`. The fixture is Windows-specific
and uses only generated disposable roots with exact native output checks.
Custom replacement comparison (same compiler, override `HUE_STD_PATH`, omit
`--packaged`, choose `--cases one_module 128_modules`): 1 synthetic module
loads 330 checked functions even if unused, warm 95.06ms and 125,455 cache
bytes; 128 modules load 2,362 checked functions (2,048 synthetic), warm
159.46ms and 865,824 bytes. Clean wall 103.77 -> 153.11ms. Image is still
9,216 bytes, 2 reachable functions; both native cache hit and exact output
passed. Two warm proof misses are expected for the conditionally verified
unused declarations that must not persist. This fallback is deliberate for
unrecognized replacements, not the shipped library scaling behavior.

## Parallel native object-key fingerprints (v2 framing)

Versioned native cache key hashes the same ordered checked and lowered
function sequences in canonical 64-entry chunks. Every original Hash
field, sequence length, chunk index and separate checked/lowered domain is
represented by full 256-bit BLAKE3 digests. Serialization order and key
are independent of worker count; bounded workers (max 8, respect jobs)
only parallelize chunk computation. All remaining source, platform and
native fields retain their existing key inputs. The cache gate still runs
verification and native planning first. V2 is a deliberate schema change,
not a truncation or drop of any key input.

Three alternating optimized-release compiler pairs, matched unique scene
workloads and exact independent proof/native output checks:

| Functions | Warm buffered wall ms | Warm parallel wall ms | Buffered key ms | Parallel key ms |
|---:|---:|---:|---:|---:|
| 273 | 94.05 | 90.21 | 1.69 | 1.37 |
| 1089 | 150.38 | 146.09 | 7.84 | 3.34 |
| 4353 | 348.19 | 330.93 | 31.70 | 10.38 |

4353: cold 611.33 -> 569.16ms, edited 532.79 -> 496.41ms, undo
353.78 -> 330.41ms; peak warm process memory 156.96 -> 156.98MB. Clean
500.54 -> 517.12ms (no object key work in clean mode, noisy; do not claim
clean gain). All exact independent audits, cached warm/undo/relocated and
runnable native results passed. Key alone is 3.05x faster and the warm
build completed 5% sooner in this matched series. Reproduce with
incremental_stencil_scale.py, --sizes 16 64 256 --variants unique --jobs 8
--pairs 3. Core key tests also vary worker count, chunk boundaries, order,
domain, item changes and multiplicity.

## Proof snapshot phase telemetry and bounded parallel typed decode

Keep the v4 full-payload checksum and all typed Entry validation, including
legacy schema handling and duplicate keys. The large-entry path only applies
at >=512KiB, with jobs>1 and up to eight available workers. Parse every raw
entry occurrence into a sequence (not a map that would discard duplicates),
then wrap each bounded worker chunk in a JSON object and use the same typed
BTreeMap decoder. Merge in original order so invalid earlier duplicates are
rejected and valid last-wins behavior is unchanged. Existing malformed,
checksum, locking, write/merge, budget and verifier-build gates remain.
Telemetry separately reports initial snapshot read, envelope, checksum,
typed entry decode, and shared-merge reread time under cache stats. These are
subcomponents of cache time, not additional phases to sum into wall time.

Three alternating optimized release pairs after telemetry baseline:

| Functions | Warm old/new wall ms | Old/new snapshot read ms | Old/new typed decode ms |
|---:|---:|---:|---:|
| 273 | 97.16 / 89.02 | 1.15 / 1.12 | .56 / .58 |
| 1089 | 150.32 / 149.37 | 3.75 / 3.27 | 1.99 / 1.68 |
| 4353 | 347.93 / 338.64 | 14.85 / 12.20 | 8.64 / 6.53 |

Small snapshots take the original path; the small wall fluctuation does
not represent a real decoder improvement. Large 4353 edited wall
503.23 -> 488.40ms; second snapshot read 13.28 -> 10.88ms. Cold
569.01 -> 563.95ms (no existing cache at open, noise); peak warm working
set 156.87 -> 158.00MB. Packaged selected 4096-function std module warm
136.61 -> 134.08ms, read 7.86 -> 6.96ms, typed decode 4.61 -> 4.04ms,
identical 9,216-byte executable. The gain is modest, but the large cache
read and edit merge phase genuinely improve. All exact independent proof,
native output and cache reuse oracles pass. Reproduce with
incremental_stencil_scale.py and std_growth.py --packaged --cases
one_large_4096. New stats fields are collected by both scripts.

### Clone-free runtime traversal

The immutable analysis visitors for record snapshot eligibility and fused-slice local use counts now share the same exhaustive runtime-child traversal match as the mutable visitor. They do not clone the expression trees just to inspect them. Three alternating same-host pairs at each size (273/1089/4353 unique functions) preserved all correctness and native/proof cache gates. Median clean lowering: 5.22 -> 4.75, 19.54 -> 18.02, 78.51 -> 72.00 ms; edited large lowering 81.11 -> 74.67 ms. Large clean wall 511.02 -> 488.56 ms, edited 488.20 -> 480.13 ms, cold 560.13 -> 564.91 ms (variance in other phases). This is an optimization of the lowering analysis, not a change to generated code or proof behavior. Raw observations: `target/perf-probes/immutable-runtime-walk-paired/1798471877702380100/results.json`.

### Cumulative compiler throughput since serial native code generation

Matched 3 alternating pairs for each of 273, 1089 and 4353 distinct functions; old serial-native host SHA256 `0D708D9ABA54ACD2EA33D76D1E4B83FD9786E285BC3A2E28B32DB407A194B269`, current measured host `D25BCD82FBA8B5A3B812913C2BE481994F05B025AE452D3C055890E5608696C3`, both 8 jobs. Every image executes the exact expected result and independently proves the same source obligations; warm, relocated and undo builds hit the equivalent full cache. Median wall ms:

| Functions | Clean old/new | Cold old/new | Warm old/new | One-body edit old/new |
|---:|---:|---:|---:|---:|
| 273 | 124.84 / 112.96 | 141.06 / 128.27 | 96.34 / 94.22 | 141.07 / 113.90 |
| 1089 | 273.52 / 198.74 | 327.53 / 230.35 | 181.59 / 147.19 | 327.48 / 194.71 |
| 4353 | 860.27 / 494.00 | 1029.89 / 562.47 | 511.64 / 334.30 | 1058.92 / 492.17 |

Largest edited build machine-code time 404.92 -> 23.94ms, warm peak working set 147.21 -> 157.39MB and warm artifact footprint 3.145 -> 4.340MB. Thus one-body edit 53.5% less wall time, clean 42.6% less, warm 34.7% less; bounded cache and worker storage are explicit tradeoffs, not universal disk savings. No source/check/target differences permitted. Raw `target/perf-probes/whole-roadmap-cumulative/1798472482384471200/results.json`; rerun via `benchmarks/systems/incremental_stencil_scale.py` with old/new executables. This covers changes since the old serial host, not every optimization since Hue began.

### Parallel local native body preparation

The same local body preparation routine is used by the serial planner and bounded dense-closure workers. Only independently verified, ordinary concrete runtime functions without local trait handles are speculatively prepared; specialized entry guards, conditional bodies, trait-dispatch cases and diagnostic fallbacks keep the original serial path. The serial reachability, assumption, dependency, order and ABI gates remain mandatory. Each worker modifies a private cloned function, and unused speculative results do not become emitted code. Three paired trials for each shape preserved all executable/proof/cache oracles. Median optimization/plan phase for 1089 functions 8.39 -> 5.90 ms clean; 4353 functions clean 29.27 -> 20.41, edited 30.11 -> 19.81, warm 29.91 -> 20.91 ms. Large wall clean 493.31 -> 485.24, edited 482.32 -> 472.02, cold 582.07 -> 553.65, warm 328.25 -> 316.76 ms. Warm peak 157.51 -> 156.26 MB. Small graph stays serial. Raw `target/perf-probes/parallel-native-prepare-paired/1798473290454377300/results.json`. Focused dense/sparse/mixed generic+trait+trust fixture matched serial/parallel native text bytes+relocations and C source/header; both normal and instrumented trust modes tested.

### Equal-count installed versus loaded standard-library growth

Windows i9-9900K, release host SHA256 02DAFD1E472F72C804C1107460DDB216FC759839940894B4F5CC3F2F0D92276D (d2c779e), three alternating pairs. Each disposable portable installation imports the same primitive helper. Zero additions versus 4,096 identical new functions distributed across 512 unrelated modules versus all appended to the actual imported primitive module. No std override, no live std modification. All three parse exactly three files and emit two reachable functions / 9,216-byte binaries. Zero/wide check five functions; dense checks 4,101. Independent proof audit confirms the wide unused invalid postcondition is ignored, explicit import rejects with HUE-M009/HUE-M012, and identical invalid body in loaded primitive rejects with HUE-M009.

| Backend | Shape | Clean | Empty private disk | Warm same | Warm second worktree | One-body edit |
|---|---|---:|---:|---:|---:|---:|
| Cranelift | zero | 61.33 | 71.59 | 59.91 | 62.31 | 70.00 |
| Cranelift | wide | 68.41 | 73.81 | 59.45 | 61.48 | 66.89 |
| Cranelift | dense | 125.41 | 164.46 | 136.27 | 140.43 | 163.83 |
| C | zero | 151.41 | 249.71 | 186.14 | 186.39 | 239.54 |
| C | wide | 161.80 | 254.56 | 190.33 | 203.74 | 250.18 |
| C | dense | 216.72 | 337.96 | 264.16 | 272.27 | 342.93 |

All wall times in milliseconds. Empty private Hue cache is not cold OS filesystem. Cranelift warm zero/wide cache footprint identical 2,803 bytes; dense 2,299,797 bytes. Warm same and relocated hit all 5 or 4,101 proofs, and Cranelift object cache hits; editing the app invalidates precisely one proof, leaving 4 or 4,100 hits, and independently clean output size and execution agree. Warm C reports one preprocess launch and one object hit; the extra modules do not add emitted bodies. Dense warm Cranelift verification 4.19ms, type 13.78ms, cache work 30.07ms, native codegen 0ms. Wide discovery 1.59ms vs 1.05ms zero, not proof growth.

Separate fresh processes with eight check iterations, private cache policy explicitly controlled. In memory-only mode an empty HUE_CACHE_DIR disables persistent reuse while preserving the Session; do not use --clean because it resets the Session each iteration. First pass 0 hits; subsequent seven hit all 5 or 4,101 proofs and parse three files only once. Median eight-pass wall: zero memory-only 21.92ms / private-disk 31.81ms, wide 28.23 / 39.60, dense 510.95 / 612.08. Dense median warm in-memory cache phase 10.50ms vs disk+memory 28.52ms; warm resolve ~8ms and type ~10–12ms. These controls identify actual overhead from adding to an already loaded module, not from the mere installed size of std.

Raw results and verification sentinels: target/perf-probes/std-equal-growth/1798476883418675500/results.json, run.json, sessions-isolated.json. Original session receipts with automatic default cache are kept separately and not presented as cold/in-memory-only. Reproduce both backend/profile controls with benchmarks/systems/std_equal_growth.py --cli PATH_TO_RELEASE_HUE --pairs 3. All fixtures are disposable; actual installed std unchanged.

### Bounded process-local library report relocation

A portable std snapshot previously compared all function/file identifiers for each reused report, then cloned and rebased all relocated proof reports on each app switch. The candidate computes exact identity once per source/settings/heap-matched layout and retains one alternate identifier layout lazily (at most 8,192 reports). If an identifier layout changes again, it replaces the retained alternate; source or policy changes must still miss the original exact snapshot gate. No persistent proof format, checksum or admission change. Both canonical and relocated report counts are exposed in inventory.

Synthetic 4,096 extra functions in loaded primitive, 4,100 portable reports per check, 5 alternating process pairs of 18 application switches (90 checks per compiler), same exact source contents and library settings. Entire proof report Debug representation, summaries, inferred requirements and diagnostics compared against independent fresh checks for both app layouts; all exact. Baseline/candidate median A wall 92.861 / 86.254 ms and cache 19.647 / 13.839 ms; B wall 87.631 / 85.947 ms and cache 15.197 / 13.652 ms. Peak working set 219.28 / 216.98 MB (no peak growth in this measured workload, not a guarantee of no extra retained bytes). Raw target/perf-probes/std-session-probe-paired.json. Reproduce: build the std_session_probe Cargo example in release against each version, retain the two executables, and run std_session_relocation.py --baseline OLD --candidate NEW --pairs 5. This is in-process source verification across worktrees, not fresh CLI native build latency.

### Generated-only Windows C link startup

Same bundled x64 runtime and direct LLD command already used by native Cranelift images is used for generated-only C images without foreign C sources/units, external libraries/HUELIBs, custom C flags or external target. Foreign/mixed paths retain their C driver; native Cranelift path is unchanged. No preprocessing, cache keys, object code, proof checks or runtime semantics are changed.

Five alternating matched process pairs of each shape/profile stage (90 builds), all exact executable exit checks, PE machine/subsystem/COFF/DLL characteristics and imported libraries match baseline. The 15 paired final warm executables also match per-DLL imported symbols.

| Generated-only workload | Warm old/new wall ms | Warm old/new link ms |
|---|---:|---:|
| Tiny primitive | 237.34 / 178.23 | 102.89 / 52.29 |
| Generic inline buffer | 244.24 / 179.87 | 108.33 / 50.04 |
| Sparse store | 247.20 / 183.40 | 102.60 / 50.44 |

Clean wall 200.02→140.48, 231.22→156.90, 249.00→180.21ms; cold wall 309.49→244.98, 330.54→262.03, 353.93→282.41. The measured gain specifically removes a C-driver link launch, not the exact C preprocessing required by object-cache correctness. Raw target/perf-probes/c-direct-link/1798478078334311100/results.json. Reproduce benchmarks/systems/c_release/direct_link.py with baseline/candidate release CLIs and optional --objdump path.

### Path-sensitive scalar constant propagation

A bounded whole-CFG fixed-point pass follows exact scalar literals through unaliased locals and direct equality/Boolean branches. Equal facts survive joins, conflicting facts and backedges invalidate them. The pass runs only after verification and retains runtime effects; no new trust or unchecked behavior. See `branch_dispatch/` for independent exhaustive opcode/input oracle and five-process paired measurements. At 8,192 calls, three common opcode distributions improve 13.894 -> 11.906, 44.073 -> 37.837, and 17.193 -> 15.404 us; two mostly-fallback distributions are near-neutral (14.889 ->14.711 and 14.713 ->14.589 us). C remains faster in the mostly-fallback distributions. The decoder IR explicitly reduces each selected branch from three multiplies/two additions to one multiply/one addition; binary 11,776 -> 11,264 bytes. Both native backends/profiles and storage modes run the focused equality, join, loop, alias, side-effect and guarded divide tests. Affected regression: 608 passed.

Separate 4,353-function scene/module scale, three alternating pairs, one worker: same 17,670 proof obligations and 42,496-byte output. Clean wall old/new 349.63/348.85 ms; warm314.27/305.66; one-edit324.30/345.62 (observed variability, not claiming faster edits). Clean native lowering5.30/5.50 ms, machine code39.06/39.46. Raw `target/perf-probes/cfg-constants-graph.json`; no significant clean-build slowdown in this test. Runtime and compiler benchmarks were sequential, not concurrent.

### General native loop-invariant expressions

A bounded natural-loop/dominator analysis extracts pure total integer expressions on stable, unaliased scalar operands; identical repeated computations share one binding. Checked operations whose safety depends on entering a loop, memory, calls, effects and strict floating-point operations are excluded. A deliberately adversarial two-field integer record map revealed that appending hoisted bindings past the canonical range initializer prevents vector recognition; corrected placement preserves the suffix (only when no dependency). Corrected focus 8 and native affected237 tests pass, including existing packed code. Initial broad610 tests passed before this correction. The independently modeled gain map has the computation before the loop in actual IR; matched release machine timing was effectively unchanged (8,192 old6.036/new6.002us, C0.442/0.440us). This is not a runtime gain. It reveals a large ordinary scalar-expression vectorization opportunity. 4,353-function graph same17,670 proof obligations/output42,496, clean365.88->350.32ms, warm309.70->319.68, edit314.86->352.45 (edited cache phase66.89->80.08ms, native lowering/machine regeneration zero both). Raw `target/perf-probes/loop-hoist-fixed-graph.json` and `loop-scale/fixed-paired.json`.

### Relational ring-index remainder

For unsigned immutable, unaliased parameter operands the proven one-wrap relation `0<cap && x<2*cap` lets native IR replace `%` with a conditional subtraction without introducing any trust. An unrestricted or conflicting-join path retains real remainder. Scalar lifetime ends may be skipped only when they need no drop; never cross a real destructor or effect. Both internal requirements and actual branch facts are accepted with conservative all-predecessor intersections, and trusted/exported entry requirements do not seed the relation. 131,072 small input pairs, 64 extreme cases, all repeated timed checksums, and the negative control `34 % 17 == 0` pass. 613 affected tests pass. Matched release snapshots at 8,192 calls: cap17 67.359->38.883us, random one-wrap67.343->39.174us, mixed65.621->42.238us, generic69.121->68.229, high-capacity61.975->62.270. Optimized C remains faster in the small-capacity case. Code size11,264 bytes unchanged. The equivalent unsigned subtract branch is visible in the actual native code. Graph 4,353 functions/17,670 obligations/42,496 output: clean354.47->349.93ms, warm308.54->320.82, edit328.25->335.71; native lower5.41->5.40. See ring_index/README and raw `target/perf-probes/one-wrap-graph.json`.
