# Representative frontend results

## Reflected writer milestone

Twenty-five interleaved fresh release-CLI checks per row on the same i9-9900K Windows host. The before and after binaries read the same current Hue std sources. Wall includes process startup and JSON. The generated example checks record reflection, two procedural attributes, write frames, ghost proofs, and explicit success and failure paths.

| Workload | Wall median / p95 (ms) | Resolve median (ms) | Verify median (ms) |
| --- | ---: | ---: | ---: |
| Native example, previous compiler | 10.889 / 11.363 | 0.560 | 0.408 |
| Native example, current compiler | 10.784 / 11.200 | 0.559 | 0.373 |
| Reflected writer, current compiler | 11.107 / 11.871 | 0.665 | 0.498 |

The native writer also ran successfully with MSVC in both profiles. It checks that a short buffer keeps its previous contents and a sufficiently large buffer receives the expected words.

## Clean native builds

Measured on an Intel Core i9-9900K, 8 cores and 16 logical processors, with 63.9 GiB RAM, Windows 10 x64, Rust 1.97.1 and the Visual Studio 2022 x64 C11 toolchain (MSVC tools 14.44.35207). The workload is generated multi-package Hue with std imports, scoped generic dispatch, contracts, records, arrays, and raw-pointer reads and writes. Its runtime calls every generated lane. Each build checks every source function. The C compilation phase covers all runtime-reachable functions.

### Frontend before and after

Five fresh in-process checks per size. This matched fixture also uses scoped generic traits and source std. Before, each fresh check prepared parser, typed-body and proof caches for a subsequent check. After, each uses the production one-shot path. These times exclude executable generation.

| Hue lines | Before median / p95 (ms) | One-shot median / p95 (ms) |
| ---: | ---: | ---: |
| 10,023 | 26.73 / 43.64 | 25.21 / 37.83 |
| 100,245 | 229.47 / 231.99 | 195.48 / 213.73 |
| 300,743 | 674.54 / 742.40 | 591.16 / 609.57 |
| 1,002,495 | 2,309.04 / 2,417.30 | 1,967.66 / 2,107.73 |

At 1M lines, type lowering took 1,011 ms after the change, parsing 483 ms, and verification 300 ms. Cache handling fell from 186 ms to 32 ms. The cumulative peak working set for the four-size benchmark process fell from 2.28 GiB to 1.92 GiB.

### Native bottlenecks

The original repository had no executable pipeline. The initial native baseline used one C translation unit and emitted snapshots for every operand. Safely inlining pure C expressions cut generated C at 300k lines from 21.5 MB to 14.7 MB and development code generation from 3.69 s to 2.99 s. Correct sequencing still requires saved values where an intervening call can mutate them. On the same 300k input, typed proof fingerprinting cut warm-cache work from 2.16 s to 0.69 s. The clean verifier still took less total time on this workload.

The compact single-unit emitter built the 1M-line development executable in 43.24 s median. Host C compilation alone took 34.33 s. The final driver uses bounded C units, parallel compiler invocations, and drops frontend state before launching them. Release disables automatic inlining even in the single-unit case after the original optimized profile spent several minutes on the large translation unit.

### Final source-to-executable results

Three measured runs per size, profile and cache mode. Median and nearest-rank p95 are in seconds. With three samples, p95 is the slowest observed run. Fresh processes used ordinary OS file caching. Several clean runs paid higher first-read costs, particularly at 1M lines. Toolchain activation and workload generation were outside the timer.

| Hue lines | Dev clean | Dev with proofs | Release clean | Release with proofs |
| ---: | ---: | ---: | ---: | ---: |
| 10,034 | 0.31 / 0.53 | 0.31 / 0.31 | 0.40 / 0.41 | 0.40 / 0.42 |
| 100,120 | 1.26 / 1.81 | 1.12 / 1.18 | 1.86 / 1.91 | 2.06 / 2.07 |
| 300,350 | 2.17 / 4.56 | 2.66 / 2.70 | 4.22 / 4.23 | 4.66 / 4.79 |
| 1,001,089 | 6.74 / 14.74 | 8.54 / 8.54 | 13.61 / 13.66 | 15.47 / 15.50 |

At 300k lines, development C compilation fell from 3.69 s in the initial emitter to 2.99 s with compact emission and to 0.88 s with seven units. At 1M lines, moving from compact single-unit C to eight units reduced the 43.24 s clean development build to 6.74 s. The 300k default development build landed at 2.17 s median against 5.35 s in the initial native baseline. These results describe the generated workload and measured host.

Median clean phases in milliseconds. The cache column includes in-process scheduling and summary bookkeeping. Load includes std reads. Code generation includes writing the C inputs to the staging directory.

| Hue lines | Profile | Load | Lex | Parse | Resolve | Types | Verify | Cache | Emit C | Compile C | Link |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,034 | dev | 4.3 | 1.2 | 5.7 | 1.1 | 11.1 | 6.0 | 0.4 | 6.4 | 128.1 | 86.7 |
| 10,034 | release | 4.3 | 1.2 | 5.6 | 1.1 | 11.4 | 5.9 | 0.4 | 6.4 | 239.3 | 93.3 |
| 100,120 | dev | 11.2 | 5.5 | 57.0 | 5.1 | 111.8 | 53.4 | 3.6 | 69.5 | 512.9 | 107.1 |
| 100,120 | release | 10.9 | 5.3 | 54.3 | 4.5 | 113.9 | 44.3 | 3.6 | 63.3 | 1367.7 | 109.7 |
| 300,350 | dev | 28.2 | 15.6 | 171.3 | 12.4 | 368.4 | 121.0 | 10.5 | 199.5 | 879.1 | 116.1 |
| 300,350 | release | 25.2 | 15.2 | 164.6 | 11.1 | 333.0 | 117.6 | 11.0 | 196.2 | 2947.2 | 167.9 |
| 1,001,089 | dev | 85.2 | 52.0 | 576.7 | 36.8 | 1240.3 | 396.3 | 42.1 | 645.4 | 2698.2 | 178.8 |
| 1,001,089 | release | 85.4 | 50.6 | 567.1 | 40.5 | 1146.1 | 388.7 | 46.4 | 644.3 | 9535.2 | 360.5 |

Sampled live process-tree peak RAM and file payloads are in MiB. RAM is the largest observed peak across three clean samples, in development and release order. Scratch bounds sum the active header, C files, objects and staged executable. Proof hit counts and retained bytes are from warm-cache development runs. The relatively small release executables reflect this workload's optimizable calls and linker removal of unused code.

| Hue lines | C units | Dev / release RAM | Dev / release executable | Dev / release scratch bound | Proof hits / checked functions | Proof snapshot |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,034 | 1 | 41.27 / 44.48 | 0.35 / 0.10 | 1.15 / 0.85 | 470 / 470 | 0.32 |
| 100,120 | 3 | 229.82 / 229.29 | 2.55 / 0.11 | 10.74 / 7.75 | 4,416 / 4,416 | 3.15 |
| 300,350 | 7 | 668.56 / 677.05 | 7.46 / 0.11 | 32.17 / 23.22 | 13,188 / 13,188 | 9.60 |
| 1,001,089 | 8 | 2239.97 / 2211.44 | 24.61 / 0.11 | 107.18 / 77.35 | 21,833 / 43,885 | 16.00 |

At 1M lines, the default 16 MiB proof budget retained 21,833 of 43,885 proofs. Proof reuse lowered verifier work from about 396 ms to 214 ms in development. Cache handling rose from 42 ms to 2.08 s. The whole clean build was faster on that workload. At 300k lines nearly all proof work was avoided, but the end-to-end proof-assisted development build still took about half a second longer. Keep persistent proofs opt-in and profile workloads with costly proofs separately.

### Edit cycles and remaining costs

The 1,010-line workload completed 200 single-function edits and complete development builds. Each build kept only the latest executable and the bounded proof snapshot, apart from the small lock markers. The 12,000-byte proof budget held in each cycle. The last 20 snapshots were 11,748 bytes each. The maximum combined executable and proof payload was 144,868 bytes. No C source, object or staging executable remained after any build. Wall time was 217 ms median and 231 ms p95.

Host C compilation remains the largest measured phase, especially in release. Type lowering is the largest frontend phase near 1M lines. The generated C header and scratch payload still scale with the compiled runtime closure. A direct development backend, smaller declaration surfaces, and less type-lowering work are candidates to measure on this workload.

## Representative verification

The benchmark checks a 97-line Hue application in three source files. Source std brings the checked project to 25 functions across 16 files. The application uses std imports, fixed and heap arrays, overlapping writable pointers, cleanup, options, explicit and inferred contracts, a loop, a macro, and compile-time evaluation. Heap checking uses the explicit allocation-success assumption.

Measured on an Intel Core i9-9900K with 8 cores and 16 logical processors, Windows 10 x64, and Rust 1.97.1 with the MSVC release target. Each scenario used 40 samples. A discarded run warmed operating-system caches. Cold CLI results use a new process per sample and include process launch and JSON collection. Session measurements exclude process launch. The baseline already includes source-based std and phase counters. The optimized build replaces separate canonicalization and reading with identity plus bytes from the same open handle and adds portable verified-library report reuse.

## Wall time

| Scenario | Baseline median | Optimized median | Baseline p95 | Optimized p95 |
| --- | ---: | ---: | ---: | ---: |
| Cold release CLI | 10.342 | 9.065 | 10.691 | 9.462 |
| Cold CLI with invalid call | 10.430 | 9.140 | 10.822 | 9.621 |
| Fresh session | 4.735 | 3.540 | 4.992 | 3.669 |
| Warm session, unchanged | 4.032 | 2.824 | 4.207 | 3.039 |
| New app in session with std proofs | 4.807 | 3.421 | 5.003 | 3.568 |
| App reloaded with std proofs | 4.552 | 3.418 | 5.355 | 3.893 |
| Local body edit | 4.412 | 3.294 | 4.758 | 3.616 |
| Changed inferred return contract | 4.335 | 3.262 | 4.707 | 3.454 |
| Edit introduces invalid std call | 4.598 | 3.428 | 5.233 | 3.620 |

Times are milliseconds. The warm median fell about 30%. The new-project scenario reused 15 verified std reports and verified 11 application functions. Incremental verification misses were one for the local body edit, two for the changed summary, and one for the invalid call. The harness compares each incremental result with a clean recheck, including proof sites, call edges and diagnostics.

## Phase medians

| Phase | Cold CLI baseline | Cold CLI optimized | Warm baseline | Warm optimized |
| --- | ---: | ---: | ---: | ---: |
| All source loading | 3.865 | 2.446 | 3.658 | 2.325 |
| Std discovery and loading, included above | 3.260 | 2.069 | 3.130 | 1.999 |
| Lexing | 0.066 | 0.070 | 0.000 | 0.000 |
| Parsing | 0.178 | 0.185 | 0.003 | 0.003 |
| Module and symbol resolution | 0.468 | 0.600 | 0.274 | 0.407 |
| Typing, IR and staging | 0.358 | 0.375 | 0.066 | 0.064 |
| Memory proof work | 0.200 | 0.203 | 0.007 | 0.007 |
| Verification cache and summary bookkeeping | 0.054 | 0.060 | 0.021 | 0.025 |
| Diagnostic aggregation and ordering | 0.0003 | 0.0020 | 0.0003 | 0.0003 |

The resolution counter includes work such as module candidate probing. Typing includes typed-cache lookup. Diagnostic rendering and process startup are outside the internal phase table. Each median is independent.

Verified std reuse is process-local. The checker still opens and reads sources to compare exact contents, then resolves and type-checks only as cache entries allow. Source loading remains the largest measured cost. Removing redundant directory probes and testing content-safe file watching on larger trees are the next measurement targets. Tokens and the typed CFG already use spans and indexed slots. Interner, arena, and parallel scheduling changes need larger workloads that identify those costs. These results make no million-line throughput claim.

[Baseline CSV](results/baseline.csv) · [Optimized CSV](results/optimized.csv) · [Reproduction steps](README.md)


## Inferred memory requirements

Run `cargo bench --bench obligations` for the two-file, three-function workload. A public writable setter forwards its inferred slice bound through a wrapper to a fixed-array caller. These release measurements use the same i9-9900K, Windows 10 Pro x64 and Rust 1.97.1 MSVC setup. Each scenario has 40 measured checks after one discarded sample. Fresh-session checks include source loading without process launch. Warm and edit checks prime the same session. File edits and the clean comparison run outside the timed interval.

| Scenario | Wall median (ms) | Wall p95 (ms) | Proof median (ms) | Proof p95 (ms) | Functions rechecked |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fresh session | 0.752 | 1.226 | 0.0537 | 0.0632 | 3 |
| Warm, unchanged | 0.264 | 0.282 | 0.0071 | 0.0074 | 0 |
| Local setter edit preserving the bound and effects | 0.654 | 0.745 | 0.0246 | 0.0261 | 1 |
| Setter edit changing the inferred bound | 0.683 | 0.710 | 0.0433 | 0.0475 | 3 |
| Edit introducing a definite invalid call | 0.788 | 0.834 | 0.0161 | 0.0167 | 1 |

The harness compares diagnostics, inferred requirements and full summaries with a fresh session for each cached check. Proof time accounts for a small part of wall time on this workload. These are measurements of this feature's workload, separate from the representative application above.


## Frontend foundation audit

Same 97-line application, Windows 10 Pro x64, Intel Core i9-9900K, Rust 1.97.1 MSVC release. Each scenario has 40 measured samples, with an initial discarded run and ordinary OS caches. The baseline is the compiler before the memory-model audit. The audited build shares exact source text across process-local caches, computes source line tables on demand, and records allocation assumptions separately. In-process scenarios compare cached results with clean checks. CLI wall time includes startup and output. Times are milliseconds.

| Wall scenario | Baseline median | Audited median | Baseline p95 | Audited p95 |
| --- | ---: | ---: | ---: | ---: |
| Cold CLI | 8.920 | 8.968 | 9.491 | 9.627 |
| Fresh session | 3.495 | 3.513 | 3.637 | 3.683 |
| Warm unchanged | 2.813 | 2.791 | 3.022 | 2.869 |
| New app with std snapshot | 3.425 | 3.387 | 3.573 | 3.475 |
| Local body edit | 3.231 | 3.214 | 3.351 | 3.400 |
| Changed inferred return contract | 3.235 | 3.198 | 3.444 | 3.383 |
| Invalid call edit | 3.407 | 3.380 | 3.727 | 3.694 |


| Cold CLI phase | Baseline median | Audited median | Baseline p95 | Audited p95 |
| --- | ---: | ---: | ---: | ---: |
| Source loading | 2.429 | 2.440 | 2.492 | 2.500 |
| Std discovery and loading, included above | 2.054 | 2.063 | 2.089 | 2.112 |
| Lexing | 0.065 | 0.067 | 0.074 | 0.074 |
| Parsing | 0.184 | 0.192 | 0.193 | 0.206 |
| Module and symbol resolution | 0.595 | 0.564 | 0.620 | 0.581 |
| Typing, IR and staging | 0.371 | 0.392 | 0.389 | 0.426 |
| Memory verification | 0.209 | 0.204 | 0.214 | 0.217 |
| Verification cache and summary bookkeeping | 0.075 | 0.069 | 0.079 | 0.079 |
| Diagnostic aggregation | 0.000 | 0.001 | 0.000 | 0.001 |


Cold and warm wall medians differ by less than 1% between these runs. The source representation change reduces retained duplicate text and delays line indexing, but this workload does not establish a material throughput gain. Source loading remains the dominant in-process phase. Directory probing and reading unchanged content are the next measured costs to investigate. Function proof misses remain one for the local body edit, two for the changed summary, and one for the invalid call.

[Baseline CSV](results/foundation-baseline.csv) · [Audited CSV](results/foundation-current.csv)


## Expression facts and inferred return ranges

Measured on the same Intel Core i9-9900K, Windows 10 Pro x64 and Rust 1.97.1 MSVC setup. Both release builds checked the existing 97-line project with source std, 25 functions and 16 total files. Each scenario used 40 samples with an initial discarded run and ordinary OS caches. Fresh CLI time includes process launch and JSON reporting. Edit scenarios compare incremental results with a clean session. Times are milliseconds.

| Scenario | Baseline median | Updated median | Baseline p95 | Updated p95 |
| --- | ---: | ---: | ---: | ---: |
| Cold CLI | 9.041 | 8.970 | 10.082 | 9.247 |
| Cold CLI, proof phase | 0.205 | 0.215 | 0.226 | 0.223 |
| Fresh session | 3.506 | 3.532 | 3.678 | 3.674 |
| Warm session | 2.792 | 2.771 | 2.921 | 2.866 |
| Warm session, proof phase | 0.007 | 0.008 | 0.008 | 0.008 |
| Local body edit | 3.222 | 3.210 | 3.494 | 3.438 |
| Changed inferred return contract | 3.238 | 3.180 | 3.428 | 3.550 |
| Invalid call edit | 3.368 | 3.435 | 3.594 | 3.725 |


The cold proof median increased by 0.010 ms, about 5% of that phase. Cold CLI, warm session and local-edit wall medians moved by less than 1%. The three-function obligations benchmark also matched clean results, rechecking zero functions for unchanged input, one for a local edit and three for a changed inferred requirement.

[Baseline CSV](results/expression-baseline.csv) · [Updated CSV](results/expression-current.csv)


## Concrete records and finite matches

Same Intel Core i9-9900K, Windows 10 Pro x64 and Rust 1.97.1 MSVC release setup. Both builds check the same 97-line application. The updated std adds one file and two verified coordinate readers. The update therefore checks 27 functions across 17 files. Forty samples per scenario use ordinary OS caches. CLI time includes process launch and structured output. Times are milliseconds.

| Scenario | Baseline median | Current median | Baseline p95 | Current p95 |
| --- | ---: | ---: | ---: | ---: |
| Cold CLI | 9.086 | 9.355 | 9.563 | 9.877 |
| Cold CLI verifier | 0.216 | 0.229 | 0.239 | 0.268 |
| Fresh session | 3.569 | 3.716 | 3.721 | 4.016 |
| Warm session | 2.811 | 2.964 | 2.895 | 3.252 |
| Local body edit | 3.261 | 3.369 | 3.468 | 3.929 |
| Inferred contract edit | 3.206 | 3.405 | 3.375 | 3.871 |
| Macro template edit | — | 3.554 | — | 4.205 |


The macro edit changes only the template. It causes one expansion miss and one function proof miss and matches a clean check. The record-layout edit regression separately confirms that cached bodies revalidate a nominal shape even when its constructor appears only in a macro expansion.

The release scaling harness checks generated modules with scalar arithmetic, bounds guards and short call edges. Each size ran 25 samples. These timings exclude process launch and std. The edited function changes its inferred constant, which requires two proof checks including its caller.

| Functions | Cold median / p95 | Warm median / p95 | Edit median / p95 |
| ---: | ---: | ---: | ---: |
| 16 | 0.875 / 1.675 | 0.378 / 0.442 | 0.728 / 0.837 |
| 128 | 3.622 / 3.802 | 1.660 / 1.756 | 2.178 / 2.419 |
| 512 | 11.394 / 12.751 | 6.073 / 6.571 | 6.592 / 6.985 |
| 2048 | 41.853 / 44.736 | 23.348 / 25.701 | 23.948 / 25.943 |


At 2,048 functions the fresh verifier phase had a 2.293 ms median. The warm check still reads and resolves the module tree. This benchmark establishes warm-cache behavior and edit scope at the measured sizes.

[Baseline CSV](results/records-baseline.csv) · [Current CSV](results/records-current.csv) · [Scaling CSV](results/records-scale.csv)


## Checked allocation effects

Measured on the Intel Core i9-9900K with Windows 10 Pro x64 and Rust 1.97.1 MSVC release. Both builds check the same 97-line application. The current source adds allocation markers and one std cleanup helper, so the project checks 28 functions instead of 27. Forty samples per scenario use ordinary OS caches. Cold CLI timing includes process launch and JSON output. Times are milliseconds.

| Scenario | Baseline median | Current median | Baseline p95 | Current p95 |
| --- | ---: | ---: | ---: | ---: |
| Cold CLI | 9.330 | 9.497 | 9.687 | 9.863 |
| Cold CLI verifier | 0.227 | 0.234 | 0.238 | 0.246 |
| Fresh session | 3.730 | 3.800 | 4.070 | 4.027 |
| Warm session | 2.962 | 3.008 | 3.065 | 3.174 |
| Local body edit | 3.380 | 3.403 | 3.694 | 3.604 |
| Inferred contract edit | 3.436 | 3.409 | 3.681 | 3.594 |
| Allocation effect edit | — | 3.373 | — | 3.671 |


The allocation-effect edit widens one imported signature without updating its caller. The check lowers the changed function and its caller, reuses every other typed body, and reports a missing call marker. Incremental diagnostics match a clean check. The number of checked functions differs between builds, so these timings measure the combined change.

[Baseline CSV](results/allocation-baseline.csv) · [Current CSV](results/allocation-current.csv)
## Shared-ownership frontend

Measured on Windows 10 Pro with an Intel Core i9-9900K. The release representative harness used 25 samples per scenario, with 97 application lines and 36 checked functions including std. Timings are milliseconds. This is a current measurement of the ordinary frontend workload.

| Scenario | Wall median / p95 | Verification median / p95 | Verification cache misses |
| --- | --- | --- | --- |
| Cold CLI | 10.583 / 11.255 | 0.393 / 0.414 | 36 |
| Fresh session | 4.548 / 4.663 | 0.301 / 0.313 | 36 |
| Warm session | 3.422 / 3.667 | 0.013 / 0.014 | 0 |
| Local body edit | 3.823 / 4.331 | 0.017 / 0.020 | 1 |

The shared-ownership example itself checked 29 functions including std with the explicit hosted allocation-success premise. Its first verification took 0.357 ms. The next 24 checks reused every verification result and had a verification median of 0.0113 ms and p95 of 0.0119 ms.

## Raw pointers and call memory facts

Release checks on Windows 10 Pro and Intel Core i9-9900K. The representative harness used 25 samples per scenario with 97 application lines and 36 checked functions including std. These are current measurements, with times in milliseconds.

| Scenario | Wall median / p95 | Verification median / p95 | Verification cache misses |
| --- | --- | --- | --- |
| Cold CLI | 11.485 / 13.937 | 0.404 / 0.662 | 36 |
| Fresh session | 4.895 / 6.145 | 0.307 / 0.465 | 36 |
| Warm session | 3.832 / 4.184 | 0.014 / 0.015 | 0 |
| Local body edit | 4.423 / 4.995 | 0.021 / 0.024 | 1 |

## Proof contracts and persistent caching

Release, Windows 10 and Intel Core i9-9900K, 25 samples per scenario. The representative workload has 97 application lines and 36 checked functions including std. Times are median / p95 in milliseconds.

| Session scenario | Wall | Verification | Proof hits |
| --- | --- | --- | --- |
| Cold CLI | 11.229 / 11.612 | 0.433 / 0.447 | 0 / 36 |
| Cold session | 4.988 / 5.447 | 0.333 / 0.499 | 0 / 36 |
| Warm session | 3.830 / 3.922 | 0.014 / 0.015 | 36 / 36 |
| Local body edit | 4.250 / 4.946 | 0.018 / 0.021 | 35 / 36 |
| Inferred contract edit | 4.316 / 4.637 | 0.046 / 0.052 | 34 / 36 |

The following is a separate paired CLI run. Each of 25 clean and persistent-warm pairs returned equivalent verification JSON.

| Workload | Mode | Wall | Verification | Disk proof hits |
| --- | --- | --- | --- | --- |
| Representative | Clean | 12.517 / 16.240 | 0.439 / 0.634 | — |
| Representative | Persistent warm | 13.812 / 16.095 | 0.093 / 0.136 | 34 / 36 |
| Proof-driven example | Clean | 10.817 / 11.168 | 0.397 / 0.412 | — |
| Proof-driven example | Persistent warm | 11.605 / 12.096 | 0.019 / 0.022 | 29 / 29 |

Disk-cache handling had medians of 1.586 ms and 1.221 ms respectively. Lower proof time came with higher median wall time on these small workloads.

## Persisting inferred requirements

25 paired release samples per workload and build on Windows, Intel Core i9-9900K, Rust 1.97.1 MSVC. All samples agreed on the proof JSON with a clean run. Times are median / p95 in milliseconds.

| Workload | Build and mode | Wall | Verification | Proof hits |
| --- | --- | --- | --- | --- |
| Inferred bounds and option presence | Baseline clean | 6.290 / 6.558 | 0.259 / 0.278 | 0 / 9 |
| Inferred bounds and option presence | Baseline persistent warm | 6.695 / 7.629 | 0.193 / 0.225 | 4 / 9 |
| Inferred bounds and option presence | Updated clean | 6.339 / 6.860 | 0.277 / 0.287 | 0 / 9 |
| Inferred bounds and option presence | Updated persistent warm | 6.651 / 6.990 | 0.024 / 0.025 | 9 / 9 |
| Representative app | Baseline clean | 12.471 / 13.256 | 0.435 / 0.449 | 0 / 36 |
| Representative app | Baseline persistent warm | 13.500 / 14.893 | 0.084 / 0.098 | 34 / 36 |
| Representative app | Updated clean | 12.500 / 13.169 | 0.453 / 0.523 | 0 / 36 |
| Representative app | Updated persistent warm | 13.581 / 14.251 | 0.090 / 0.109 | 34 / 36 |

The inferred-requirements sample now skips five more proofs on restart. Disk-cache work there rose from 0.559 to 0.643 ms median. The proof phase got faster, but the total CLI time did not show a material win; a clean run is still faster on both small workloads. The representative app has no inferred entry requirements. Its two exclusions are a callee that assumes allocation succeeds and the caller that depends on it.

## Cross-package trait coherence

40 paired clean release runs per workload and build on Windows 10 Pro with an Intel Core i9-9900K and Rust 1.97.1 MSVC. The baseline is the compiler before the grouped coherence diagnostic and canonical type resolution changes. The runner alternates binary order. It checks equivalent successful proofs and one coherence error on each failing run. Times are median / p95 in milliseconds. Resolution includes the coherence pass.

| Workload | Build | CLI wall | Resolution | Verification |
| --- | --- | --- | --- | --- |
| Five-package diamond | Baseline | 6.566 / 6.915 | 0.304 / 0.313 | 0.086 / 0.090 |
| Five-package diamond | Updated | 6.591 / 6.940 | 0.314 / 0.319 | 0.085 / 0.089 |
| Five-package conflict | Baseline | 5.937 / 6.384 | 0.295 / 0.355 | 0 / 0 |
| Five-package conflict | Updated | 5.998 / 6.492 | 0.320 / 0.350 | 0 / 0 |
| 256 distinct implementations | Baseline | 18.766 / 22.310 | 3.105 / 3.299 | 0.448 / 0.495 |
| 256 distinct implementations | Updated | 19.121 / 20.797 | 3.383 / 3.576 | 0.447 / 0.495 |

The scaled workload added 0.277 ms to median resolution and 0.355 ms to median CLI wall time. The five-package diamond added 0.010 ms to median resolution. Conflict checks finished in resolution, before proof checking. These are measurements of the full resolution phase on these workloads. Use `benchmarks/coherence.py` to reproduce them.

## Scoped trait scaling

The [scale harness](README.md#generated-scoped-trait-workload) generates five source packages with generic trait calls, public contracts, standard-library helpers, and checked raw pointer reads and writes. The host was an Intel Core i9-9900K (8 cores, 16 logical processors) with 63.9 GiB RAM, Windows 10 Pro build 19045, and Rust 1.97.1 MSVC with release optimization. Times are milliseconds. A cold run begins with an empty Hue session in the benchmark process. The file cache belongs to the operating system. The benchmark's cold p95 is sensitive to an unusually slow first read, such as the 6.58 s load seen in the pre-change million-line run. With five or seven samples, nearest-rank p95 is the maximum observed sample.

The [legacy baseline](results/scoped-scale-baseline.jsonl) and [witness cache run](results/scoped-scale-current-legacy.jsonl) use the same globally coherent source graph. Scoped selection introduced a type-cache dependency containing the selected implementation's function and concrete receiver. At 1,002,078 lines the unchanged type check went from **40,000 typed-body misses to zero**. The legacy warm median fell from 1,749 to 921 ms while all 40,029 proof results already hit. Typing previously took 1,012 ms on that warm run, compared with 13 ms in the proof phase. Caching the newly reusable typed bodies increased cold cost on 100k lines from 270 to 315 ms. The larger retained AST copies made this particularly visible in the type phase (100 to 144 ms).

Shared immutable function AST bodies reduced that copy cost. The [matching legacy run](results/scoped-scale-shared-ast-legacy.jsonl) recovered most of the cold regression. The scoped source graph has competing adapters for the same concrete application and every telemetry module selects a witness. Comparing the [witness cache run](results/scoped-scale-current-scoped.jsonl) with [shared AST bodies](results/scoped-scale-shared-ast-scoped.jsonl), the 1,002,495-line cold median fell from **3,102 to 2,669 ms** and the warm median from **956 to 860 ms**.

Parsing now flags actual staged expressions. A file containing proof directives alone can bypass the staging walk and share its parsed function bodies unchanged. At the largest scoped size this reduced warm resolution from **402 to 84 ms**, cold wall time from **2,669 to 2,277 ms**, and warm wall time from **860 to 461 ms**. Warm cache bookkeeping and typing remained the largest phases at 152 and 145 ms respectively. Warm proof execution was 13 ms. On cold checks, typing was 1,149 ms, parsing was 415 ms, and proof execution was 298 ms. These phase medians summarize separate per-sample observations.

### Matched legacy checks

The two runs use the same unscoped source graph and retain the original global coherence rules. Cells show median / p95 wall time in ms. See the [baseline](results/scoped-scale-baseline.jsonl) with seven samples per cell and the [final build](results/scoped-scale-final-legacy.jsonl) with five. Cumulative process residency over all modes fell from 3.70 to 2.35 GiB.

| Source lines | Scenario | Baseline | Final |
| --- | --- | ---: | ---: |
| 10,018 | Cold session | 29.5 / 112.6 | 30.0 / 53.9 |
| 10,018 | Warm | 20.8 / 22.6 | 8.4 / 8.5 |
| 10,018 | No-op rebuild | 37.1 / 39.4 | 23.8 / 26.3 |
| 10,018 | Single-function edit | 37.4 / 41.2 | 25.3 / 25.6 |
| 10,018 | Public contract edit | 28.9 / 34.7 | 12.5 / 17.4 |
| 100,203 | Cold session | 269.6 / 922.8 | 225.2 / 269.4 |
| 100,203 | Warm | 159.4 / 162.2 | 47.9 / 49.2 |
| 100,203 | No-op rebuild | 168.9 / 179.5 | 64.4 / 65.1 |
| 100,203 | Single-function edit | 174.4 / 187.5 | 65.1 / 67.9 |
| 100,203 | Public contract edit | 218.3 / 229.6 | 92.3 / 99.8 |
| 1,002,078 | Cold session | 2,633.5 / 9,091.3 | 2,326.4 / 2,435.6 |
| 1,002,078 | Warm | 1,748.5 / 1,821.8 | 450.0 / 461.6 |
| 1,002,078 | No-op rebuild | 1,890.7 / 1,920.6 | 470.9 / 489.1 |
| 1,002,078 | Single-function edit | 1,981.3 / 2,027.6 | 475.9 / 484.5 |
| 1,002,078 | Public contract edit | 2,857.6 / 2,956.4 | 938.2 / 956.0 |

### Final scoped checks

Five release samples per cell. Cells show median / p95 wall time in ms. The [raw scoped run](results/scoped-scale-final-scoped.jsonl) contains phase timings, cache statistics, and resident memory.

| Scenario | 10,023 lines | 100,245 lines | 1,002,495 lines |
| --- | ---: | ---: | ---: |
| Cold session | 26.9 / 40.9 | 227.0 / 245.6 | 2,276.7 / 2,427.9 |
| Warm | 7.6 / 8.0 | 49.2 / 50.7 | 460.6 / 469.4 |
| No-op rebuild | 21.1 / 22.9 | 61.3 / 62.0 | 477.3 / 498.3 |
| Single-function edit | 23.5 / 23.6 | 63.5 / 68.8 | 483.6 / 499.6 |
| Public contract edit | 12.5 / 12.7 | 96.0 / 101.1 | 941.9 / 953.3 |
| Module selection edit | 28.0 / 28.9 | 66.8 / 69.9 | 492.9 / 505.5 |

At 1,002,495 lines the warm check hit all **40,029** typed bodies and proofs. One function edit missed **1** of each. The module selection edit missed **96** of each and reused **39,933**. The shared public contract edit missed **2** typed bodies and **40,000** proofs. Peak process residency reached **2.35 GiB** across the scopes and modes in the final run, compared with **3.21 GiB** in the shared-body scoped run before the staging change. That measure is the process high-water mark after the given case, so earlier modes and allocator retention contribute to it.

### Provisional scoped regression budgets

On the reference host, use the same source generator, release settings, and ordinary warmed filesystem conditions. Rerun a suspected wall-time regression to account for Windows file-read variance. The same local, selection, warm, and no-op cases should keep the exact proof miss counts above. The time budgets are p95 in ms with headroom above the observed final run.

| Scenario | ~10k lines | ~100k lines | ~1M lines |
| --- | ---: | ---: | ---: |
| Cold session | 55 | 300 | 2,900 |
| Warm | 12 | 65 | 600 |
| No-op rebuild | 30 | 80 | 650 |
| Single-function edit | 31 | 90 | 650 |
| Public contract edit | 18 | 130 | 1,200 |
| Module selection edit | 37 | 90 | 650 |
| Cumulative peak process residency | 0.06 GiB | 0.33 GiB | 3.00 GiB |

Keep separate native lowering, emission, and linker measurements when the backend can produce executables. These are frontend and proof-checking budgets for the generated source graphs.

## Filesystem modules and incremental checking

Windows x64 release compiler, 20 samples per scenario. The representative project has three application modules and uses the bundled standard library. Clean CLI timing includes process startup and formatting. Session timings cover loading, resolution, type checking and verification. The benchmark compares each edited result with a fresh check.

| Scenario | Median wall ms | p95 wall ms | Median resolve ms | Median verify ms | Proof misses |
|---|---:|---:|---:|---:|---:|
| Clean CLI | 27.928 | 29.141 | 2.179 | 7.099 | 166 |
| Fresh session | 17.295 | 18.638 | 2.706 | 5.914 | 166 |
| Unchanged session | 7.860 | 8.080 | 2.639 | 0.082 | 0 |
| Edit a function body | 7.791 | 10.088 | 2.565 | 0.091 | 1 |
| Edit an inferred requirement | 8.012 | 9.561 | 2.596 | 0.124 | 2 |

The unchanged run reuses parsed syntax, typed bodies, and proof reports. Resolution still checks current module paths, bindings, and visibility. The body edit preserves caller proofs. Changing the inferred requirement rechecks its caller.

```powershell
cargo build --offline --release
cargo bench --offline --bench representative -- --samples 20
target/release/hue.exe verify examples/scoped_traits --package app --repeat 21 --timings --json
target/release/hue.exe verify examples/scoped_traits --package app --repeat 21 --timings --clean --json
```

The five-package scoped-trait example verified in both modes. The warm session reused five parsed files and eight proofs per pass. Clean passes rechecked all eight proofs. The median Memory Checker phase for passes 2–21 was 0.073 ms clean and 0.004 ms warm.
