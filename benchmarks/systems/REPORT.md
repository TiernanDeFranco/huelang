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
