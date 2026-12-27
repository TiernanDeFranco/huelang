# Systems benchmark evidence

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
Compare Cranelift release at `e3f9568` with the same sources plus the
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
