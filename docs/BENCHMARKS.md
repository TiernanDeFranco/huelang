# Frontend benchmark

[Iterator performance, worker-pool scaling, and native build costs](../benchmarks/PARALLELISM.md)

## Packed animation file I/O

The [benchmark](../tools/src/bin/hue-bench-asset-io.rs) generates 2,040 quantized samples, writes a 2,275-byte packed animation track and checks the same checksum from 32 fixed random-access queries. The historical measurement used a 2,218-byte raw DEFLATE stream (97.5% of the packed track). The current Rust runner compresses the same track with flate2 and reports the actual compressed size for each run. The compressed case reads a real file and decodes directly into a caller-provided 4 KiB array. Both references use the same vendored raw DEFLATE bridge as Hue. C and Rust link an instrumented copy of that bridge to count its malloc and calloc requests.

Windows 10 x64 build 19045, Intel Core i9-9900K, release native outputs and 17 measured processes per row after one warm-up. The OS page cache stays enabled. Values are medians. The random-access interval includes the full group of 32 queries. Peak measures process working-set high water, not per-codec memory. Codec allocations exclude file I/O and process startup. Hue uses inline source and destination buffers, and the recorded allocation counts refer to the instrumented C and Rust codec runs.

| Input | Backend | File load (µs) | Decode (µs) | Decode (MB/s) | Lookup (ns/sample) | Peak (KiB) | Codec allocation requests |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Packed | Hue C | 160.70 | — | — | 28.12 | 3,380 | — |
| Packed | Hue Cranelift | 163.80 | — | — | 53.12 | 3,416 | — |
| Packed | C | 126.00 | — | — | 12.50 | 3,388 | — |
| Packed | Rust | 89.50 | — | — | 9.38 | 3,496 | — |
| DEFLATE | Hue C | 150.50 | 34.40 | 66.1 | 21.88 | 3,440 | — |
| DEFLATE | Hue Cranelift | 133.40 | 32.90 | 69.1 | 50.00 | 3,500 | — |
| DEFLATE | C | 100.20 | 25.50 | 89.2 | 9.38 | 3,444 | 3 |
| DEFLATE | Rust | 90.80 | 30.10 | 75.6 | 9.38 | 3,556 | 3 |

The harness also reports separate process wall time, which includes OS startup and showed much higher run-to-run variance. These are track-sized file and decode measurements. Large contiguous codec throughput is a separate workload.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-asset-io -- --hue C:/path/to/hue.exe --cc C:/path/to/clang.exe --runs 17 --deflate
```

## Inline C host builds

Measured on Windows 10 x64 build 19045 with an Intel Core i9-9900K and the bundled Clang/LLD. Each row uses nine builds after a separate first build. The filesystem cache stays enabled. Times are milliseconds, and p95 is the nearest-rank percentile.

The harness builds the [Hue image example](../examples/inline_c/main.hue) and a [standalone C version](../benchmarks/inline_c/main.c) with the same vendor source, helper functions, and output checks. Both use three translation units, parallel compilation, the same compiler and linker, and `-O0` for development or `-O2 -fno-inline` for release. Each edit changes the same header macro to a fresh value. Both executables must return zero before editing and one after each edit. Hue can reuse objects from the exact preprocessed bytes. The standalone C harness rebuilds objects using the fixture's known header dependencies and file timestamps.

The baseline used the portable release before automatic header binding.

| Build | Development wall median / p95 | Release wall median / p95 | Objects rebuilt |
| --- | ---: | ---: | ---: |
| Hue clean | 118.77 / 124.61 | 122.02 / 125.94 | 3 / 3 |
| Standalone C clean | 96.72 / 101.21 | 101.52 / 103.78 | 3 / 3 |
| Hue unchanged, warm C cache | 191.81 / 205.98 | 194.22 / 196.50 | 1 / 3 |
| Hue header edit, clean | 120.39 / 123.33 | 125.31 / 147.16 | 3 / 3 |
| Hue header edit, warm C cache | 237.22 / 246.24 | 237.31 / 267.41 | 2 / 3 |
| Standalone C header edit | 98.33 / 101.13 | 106.80 / 118.42 | 2 / 3 |

For clean release builds, median compile and link times were 56.64 and 57.48 ms for Hue, and 46.15 and 54.87 ms for standalone C. Hue's verifier took 0.19 ms median. The optional cache avoided recompiling the vendor object after each macro edit because that macro only affected the bridge. On this small project, preprocessing and checking the toolchain fingerprint cost more than rebuilding both foreign objects.

The same comparison with automatic header binding enabled checks the C declarations against the explicit Hue record and trusted function signature in the existing image example.

| Build | Development wall median / p95 | Release wall median / p95 | Objects rebuilt |
| --- | ---: | ---: | ---: |
| Hue clean | 153.72 / 159.72 | 155.09 / 160.55 | 3 / 3 |
| Standalone C clean | 96.18 / 99.42 | 99.93 / 103.85 | 3 / 3 |
| Hue unchanged, warm C cache | 223.09 / 231.71 | 226.49 / 230.64 | 1 / 3 |
| Hue header edit, clean | 153.02 / 154.96 | 157.56 / 163.36 | 3 / 3 |
| Hue header edit, warm C cache | 264.35 / 277.83 | 266.09 / 278.14 | 2 / 3 |
| Standalone C header edit | 96.96 / 105.21 | 101.30 / 104.81 | 2 / 3 |

Clean release median times were 32.99 ms for header extraction, 0.16 ms for Hue verification, 54.93 ms for native compilation, and 57.32 ms for linking. Header extraction accounts for most of the increase over the Hue baseline. After nine header edits, each cache held 11 objects, totaling 18,045 bytes for development and 12,123 bytes for release. The cache remains slower on this workload despite reusing both unchanged foreign objects or one after each edit.

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-inline-c -- --hue PATH_TO_PACKAGED_HUE_EXE
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-inline-c -- --hue PATH_TO_PACKAGED_HUE_EXE --release
```

## C callback and opaque handle smoke build

The [mixed-language example](../examples/c_callbacks_handles/main.hue) imports one header and one C translation unit, acquires and closes a C-owned handle, and passes a Hue function to C. The release compiler was extracted from the Windows x64 ZIP. Only Windows directories were on `PATH`. On a Core i9-9900K, each row covers five separate `hue build --clean --timings --json` processes with the OS file cache enabled. Execution is excluded from build time. All 20 executables returned zero.

| Backend | Profile | Wall median (ms) | Wall max (ms) | Verification median (ms) |
| --- | --- | ---: | ---: | ---: |
| C | Development | 160.27 | 1008.05 | 0.129 |
| C | Release | 162.35 | 167.49 | 0.129 |
| Cranelift | Development | 124.06 | 135.46 | 0.116 |
| Cranelift | Release | 131.87 | 135.73 | 0.115 |

The first-measured group has a large wall-time outlier. This is a small toolchain smoke workload, not a large-project performance estimate.

## Checked frontend workload

Run `cargo bench --bench frontend` from the Hue project root. The harness emits CSV and checks that each generated project verifies successfully.

Hardware and toolchain used for this run

- Intel Core i9-9900K with 8 cores and 16 logical processors
- Windows 10 build 19045, x86-64 MSVC target
- Rust 1.97.1 and the optimized Cargo benchmark profile

The workload uses 16 functions per external module, with scalar arithmetic, guarded slice indexing, and a scalar call within each module. Each round starts a fresh Hue session, repeats the check in that session, and edits one literal in the first module while keeping its source width and public signature. Fixture writes sit outside the measured interval. The operating system file cache stays enabled.

Each cell is the median of five samples. Times are milliseconds. Cache columns report hits/misses for source-file parsing, function typing, and function verification. Resolution includes source I/O, module discovery, imports, and the parse-cache lookup. Typing includes signature analysis, typed-cache lookup, and body and effects analysis on misses. Verification includes call-graph scheduling, verification-cache lookup, proof work and inference on misses, and summary composition. Phase medians can come from different samples, and total time includes overhead outside the phase timers.

| Functions | Scenario | Total | Lex | Parse | Resolve | Type | Verify | Parse cache | Type cache | Verify cache |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 16 | Cold | 0.859 | 0.014 | 0.040 | 0.618 | 0.106 | 0.089 | 0/2 | 0/16 | 0/16 |
| 16 | Warm | 0.472 | 0.000 | 0.000 | 0.441 | 0.019 | 0.012 | 2/0 | 16/0 | 16/0 |
| 16 | One edit | 0.736 | 0.013 | 0.026 | 0.631 | 0.025 | 0.016 | 1/1 | 15/1 | 15/1 |
| 128 | Cold | 3.932 | 0.065 | 0.283 | 2.278 | 0.719 | 0.578 | 0/9 | 0/128 | 0/128 |
| 128 | Warm | 2.123 | 0.000 | 0.000 | 1.917 | 0.138 | 0.070 | 9/0 | 128/0 | 128/0 |
| 128 | One edit | 2.602 | 0.031 | 0.037 | 2.297 | 0.163 | 0.074 | 8/1 | 127/1 | 127/1 |
| 512 | Cold | 12.883 | 0.163 | 1.166 | 7.407 | 2.911 | 1.215 | 0/33 | 0/512 | 0/512 |
| 512 | Warm | 7.999 | 0.000 | 0.000 | 7.100 | 0.646 | 0.250 | 33/0 | 512/0 | 512/0 |
| 512 | One edit | 8.324 | 0.015 | 0.030 | 7.321 | 0.674 | 0.260 | 32/1 | 511/1 | 511/1 |
| 2048 | Cold | 49.349 | 0.606 | 4.250 | 28.204 | 11.611 | 4.084 | 0/129 | 0/2048 | 0/2048 |
| 2048 | Warm | 30.801 | 0.000 | 0.000 | 27.088 | 2.667 | 1.008 | 129/0 | 2048/0 | 2048/0 |
| 2048 | One edit | 31.378 | 0.014 | 0.032 | 27.646 | 2.743 | 1.012 | 128/1 | 2047/1 | 2047/1 |

At 2,048 functions, the edit reparsed one source file and rechecked one function through typing and verification. The direct caller reused its cached results because the callee contract and summary were unchanged. Resolution and source reads accounted for most warm-session time on this workload.


The benchmark exercises scalar and slice proof paths. Separate regression tests cover quantified proof budgets, trait refinement and rechecking callers after an inferred guarantee changes.

## Metaprogramming frontend rerun

The release benchmark still checks the ordinary scalar and slice workload. At 2,048 functions, the median was 49.093 ms cold, 31.219 ms warm, and 31.239 ms after one edit. The edit retyped and reverified one function.

The declarative example is a separate cache smoke check. Running `hue expand examples/valid/pattern_macros.hue --json --timings --repeat 2` gives four cold expansion misses and four warm hits. The integration suite also changes one macro definition and verifies that the unaffected expansion is reused.

The [representative 97-line application](../benchmarks/RESULTS.md) is measured separately with release process timings, phase counters and p95.

## Three-clause contract migration

Median verifier phase time from 31 fresh sessions per project on the same Windows host. Both compilers were built with Rust's release profile. The baseline used the original project and standard-library sources. The revised run used the same workloads after migrating their annotations. Both runs enabled the same allocation-success setting. Verification status matched for every project.

```powershell
hue verify examples/representative --clean --json --timings --repeat 31 --assume-allocation-success
```

| Existing project | Before | After |
| --- | ---: | ---: |
| Representative | 4.718 ms | 4.607 ms |
| Verified game | 4.815 ms | 4.955 ms |
| Engine scene | 4.588 ms | 4.633 ms |
| Trait collections | 0.166 ms | 0.174 ms |
| Async children | 6.576 ms | 6.656 ms |

## Historical frame checks and proof-directed branches

Measured on Windows 10 build 19045 with an Intel Core i9-9900K, 64 GB RAM, Rust 1.97.1 and Visual Studio 2022 x64 MSVC. The generated workload uses source std, multipackage trait dispatch, contracts and known raw storage. Both compilers use optimized Rust builds. The profiles below select how the generated C is compiled. The baseline uses the old compiler and its original std. The final std adds one checked sorting helper and effect declarations. The baseline has five samples per size and the final run has seven. On these sample counts p95 is the maximum. File caches stay enabled.

```powershell
cargo build --release --offline
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-build -- --lines 10000,100000 --profiles dev,release --modes clean,proof --samples 7 --edits 12 --run-samples 12
```

| Lines | Build | Wall median / p95 | Verify median | Proof hits | Executable bytes |
| ---: | --- | ---: | ---: | ---: | ---: |
| 10,034 | Baseline dev clean | 293.81 / 552.52 ms | 4.40 ms | 0 | 365,056 |
| 10,034 | Final dev clean | 280.92 / 503.94 ms | 6.23 ms | 0 | 365,056 |
| 10,034 | Final dev cached | 311.31 / 340.40 ms | 0.20 ms | 475 / 475 | 365,056 |
| 10,034 | Final release clean | 403.58 / 407.14 ms | 5.89 ms | 0 | 109,568 |
| 10,034 | Final release cached | 407.00 / 422.58 ms | 0.16 ms | 475 / 475 | 109,568 |
| 100,120 | Baseline dev clean | 953.07 / 1,744.66 ms | 38.22 ms | 0 | 2,677,248 |
| 100,120 | Final dev clean | 961.98 / 1,734.15 ms | 50.93 ms | 0 | 2,677,248 |
| 100,120 | Final dev cached | 1,151.99 / 1,168.96 ms | 1.94 ms | 4,421 / 4,421 | 2,677,248 |
| 100,120 | Final release clean | 1,851.79 / 1,868.09 ms | 49.31 ms | 0 | 112,128 |
| 100,120 | Final release cached | 2,043.16 / 2,119.34 ms | 1.95 ms | 4,421 / 4,421 | 112,128 |

The 100,120-line final clean dev build spent median 11.21 ms loading, 5.56 ms lexing, 56.19 ms parsing, 4.67 ms resolving, 111.78 ms typing, 50.93 ms verifying, 4.44 ms in cache handling, 64.54 ms emitting C, 457.89 ms compiling C, and 97.33 ms linking. The median sampled process-tree peak was 230.9 MiB. The interim verifier took 55.29 ms on this workload. The final version skips effect projection for local-only storage and avoids re-assuming a requirement when there is no later clause. Verification still costs more than before the new proof tracking. Persisted proof handling took 249.35 ms on warm dev builds at this size. The clean path had the lower median end-to-end time.

Across 12 edit/build cycles, the 10,034-line project took 312.67 / 342.44 ms with a median 474 of 475 proof hits. The 100,120-line project took 1,198.68 / 1,221.34 ms with 4,420 of 4,421 hits. The largest retained executable plus proof cache was 736,531 and 6,334,701 bytes respectively. Every cycle published the current executable and left no generated source or object files. The harness checks the executable exit code after all build modes and edit cycles.

At 100,120 lines, process launch through exit took 5.00 ms median in clean dev and 4.01 ms median in clean release across 12 launches. The p95 was 1,029.94 / 35.34 ms. These measurements include startup and cannot isolate the runtime effect of branch elimination. Native regressions compare the generated branch shape and execute both build profiles. This run establishes no SIMD or million-line throughput claim.

## Unified symbolic proofs

Reran the generated project benchmark on the same i9-9900K and Windows x64 MSVC toolchain after adding `spec fn`, named proofs, and concrete trait models. Five fresh processes per build mode and seven edit cycles per project. The stock workload provides a build-throughput comparison with the prior run. The separate checked example exercises the new vocabulary directly.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-build -- --lines 10000,100000 --profiles dev --modes clean,proof --samples 5 --edits 7
target/release/hue.exe verify examples/valid/spec_contracts.hue --json --timings --repeat 12
```

| Lines | Scenario | Wall median / p95 | Verify median | Proof hits (median) |
| ---: | --- | ---: | ---: | ---: |
| 10,034 | Clean dev | 308.23 / 385.98 ms | 6.09 ms | 0 |
| 10,034 | Cached dev | 310.48 / 328.08 ms | 0.19 ms | 475 / 475 |
| 10,034 | Edit and rebuild | 325.20 / 346.34 ms | 0.35 ms | 474 / 475 |
| 100,120 | Clean dev | 967.47 / 1,758.36 ms | 53.40 ms | 0 |
| 100,120 | Cached dev | 1,155.81 / 1,177.73 ms | 1.96 ms | 4,421 / 4,421 |
| 100,120 | Edit and rebuild | 1,190.74 / 1,230.92 ms | 2.06 ms | 4,420 / 4,421 |

The 100,120-line clean median moved from 961.98 to 967.47 ms, with 231.3 MiB median sampled process-tree peak. Verification moved from 50.93 to 53.40 ms. The 100,120-line proof snapshot occupied 3,657,453 bytes in the warm run. Clean builds had the lower full-build median.

In one 12-check release session on the std-backed symbolic proof example, initial verification took 0.462 ms with 35 misses. The median of the 11 repeat checks was 0.018 ms with 35 hits. That internal timing covers verification and leaves source loading, typing and process startup to their separate measurements. The named contract cache regression independently checks that edited model expressions invalidate affected proofs and an independently verified implementation-only edit preserves callers' hits.
