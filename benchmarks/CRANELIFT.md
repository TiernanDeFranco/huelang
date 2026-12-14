# Direct native backend benchmark

The harness checks that each backend produces the expected exit status and interleaves build order. It samples a mixed Hue/C clamp project, a verified arithmetic kernel, and generated modular Hue telemetry transforms. Each transform has a checked range contract and contributes to the result. The kernel runs 1,048,576 state-dependent arithmetic updates through bounded loops. Executable wall time includes process launch.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_PACKAGED_HUE_EXE --samples 9 --rss
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_PACKAGED_HUE_EXE --workloads 300000,1000000 --modes clean --samples 5 --rss
```

`--rss` samples the compiler process tree on Windows and Linux. Short process peaks can fall between samples; the RSS metric is omitted if nothing was sampled. Clean mode disables Hue proof and object caches. Edit mode changes one Hue function without changing its callable contract and enables a separate persistent proof cache for each backend. Mixed clamp has trusted foreign effects, so its edits exercise the clean verification path. `--foreign-cache` explicitly adds the Windows C object cache to mixed edits. The filesystem cache stays enabled in every mode.

## Packaged C baseline

Reproduced on Windows 10 build 19045, Intel Core i9-9900K (8 cores, 16 logical processors), with packaged Hue, Clang and LLD. The fixture is [clamp](../examples/c_imports/main.hue). Each profile has 20 clean runs after two warmups. Its executable exited `0` in both profiles. Times are median / p95 in milliseconds.

| Phase | Development | Release |
| --- | ---: | ---: |
| Load | 0.301 / 0.318 | 0.298 / 0.376 |
| Lex | 0.018 / 0.020 | 0.019 / 0.023 |
| Parse | 0.075 / 0.086 | 0.077 / 0.087 |
| C header extraction | 33.865 / 34.650 | 33.394 / 35.141 |
| Resolution | 0.364 / 0.484 | 0.358 / 0.517 |
| Types and typed IR | 0.137 / 0.153 | 0.136 / 0.141 |
| Verification | 0.111 / 0.120 | 0.108 / 0.130 |
| C emission | 0.059 / 0.061 | 0.062 / 0.067 |
| C compile | 50.945 / 55.612 | 53.346 / 56.838 |
| Link | 57.709 / 62.113 | 58.534 / 65.140 |
| Publish | 0.531 / 0.569 | 0.535 / 0.555 |
| **Total** | **152.020 / 157.534** | **154.086 / 165.668** |

The development executable was 54,784 bytes and its objects totaled 3,394 bytes. Release was 54,272 and 2,594 bytes respectively.

## Proof-directed native output

The [bounds regression](../tests/native_cranelift.rs) checks that the verifier's precondition removes the redundant branch in `get` while retaining the unknown-input guard in `lookup`. Both C and Cranelift outputs executed with exit `0` in both profiles. Win64 release disassembly shows one indexed load in `get` and a comparison, conditional branch and call in `lookup`.

```asm
; get body, excluding the prologue and epilogue
mov    (%rcx,%r8,4),%eax

; lookup guard and verified call path
cmp    %rdx,%r8
jb     in_bounds
; out-of-bounds path returns zero
in_bounds:
call   get
```

## Matched current backends

Used the same host and portable native tools. Both backends ran through the current optimized Rust CLI and shared Hue optimizer. Each smaller workload has nine measured builds per profile and mode. The 101,417-line workload has seven. Each series has two warmups. The backends alternate launch order. Times are median / nearest-rank p95 in milliseconds.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_PACKAGED_HUE_EXE --workloads clamp,kernel,100,10000 --samples 9 --run-samples 21 --rss
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_PACKAGED_HUE_EXE --workloads 100000 --samples 7 --run-samples 7 --rss
```

### Clean build time

| Workload | Lines | Dev C | Dev Cranelift | Release C | Release Cranelift |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mixed clamp | 48 | 162.74 / 174.70 | 124.92 / 135.27 | 162.86 / 173.08 | 128.19 / 151.27 |
| Pure loop kernel | 75 | 129.80 / 139.52 | 52.73 / 59.52 | 131.21 / 142.81 | 57.19 / 63.33 |
| Pure telemetry | 113 | 116.83 / 140.85 | 48.58 / 60.05 | 130.92 / 140.27 | 51.95 / 60.20 |
| Pure telemetry | 10,148 | 341.52 / 348.50 | 152.26 / 163.47 | 727.12 / 767.80 | 182.55 / 202.63 |
| Pure telemetry | 101,417 | 1,114.33 / 1,151.20 | 967.62 / 997.29 | 2,034.57 / 2,112.75 | 1,220.89 / 1,298.18 |

### Single-function edit with persistent proofs

| Workload | Lines | Dev C | Dev Cranelift | Release C | Release Cranelift |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mixed clamp | 48 | 163.24 / 176.20 | 135.80 / 149.09 | 178.95 / 191.29 | 144.86 / 159.12 |
| Pure loop kernel | 75 | 133.55 / 141.76 | 61.16 / 67.69 | 142.33 / 152.54 | 59.55 / 76.56 |
| Pure telemetry | 113 | 133.20 / 151.91 | 56.87 / 67.35 | 141.07 / 147.13 | 56.68 / 62.72 |
| Pure telemetry | 10,148 | 373.32 / 383.52 | 179.67 / 201.89 | 754.51 / 773.52 | 207.95 / 218.63 |
| Pure telemetry | 101,417 | 1,361.52 / 1,399.11 | 1,212.58 / 1,237.10 | 2,262.90 / 2,445.73 | 1,466.21 / 1,496.15 |

On 101,417 lines, the development Cranelift edit reused 10,157 proofs. The verifier median fell from 40.48 to 7.94 ms, while cache handling rose from 6.81 to 272.06 ms. Total edit time increased. These builds re-emit native code for the whole reachable program. The optional incremental C object cache was off in this comparison.

### Development phase timing

Each entry is median / p95 in milliseconds. Phase timings are measured separately from end-to-end time, which also includes CLI startup and other overhead. Other backend emission covers the remaining in-process emission time, including source generation when C is emitted. The C compile phase includes work to stage C and spawn compiler processes. Object emission includes writing Cranelift's object bytes to the scratch workspace.

| Phase | Clamp C | Clamp Cranelift | 101,417 lines C | 101,417 lines Cranelift |
| --- | ---: | ---: | ---: | ---: |
| Load source | 0.138 / 0.159 | 0.135 / 0.148 | 18.905 / 20.842 | 19.427 / 20.135 |
| Lex | 0.015 / 0.020 | 0.015 / 0.016 | 6.481 / 6.758 | 6.422 / 6.731 |
| Parse | 0.075 / 0.093 | 0.074 / 0.076 | 62.076 / 67.415 | 62.072 / 65.228 |
| C header extraction | 33.183 / 34.918 | 33.471 / 34.487 | 0.000 / 0.000 | 0.000 / 0.000 |
| Resolution | 0.287 / 0.343 | 0.291 / 0.318 | 8.173 / 9.266 | 8.309 / 8.934 |
| Type checking and typed IR | 0.145 / 0.158 | 0.146 / 0.151 | 106.064 / 111.719 | 105.760 / 113.362 |
| Verification | 0.111 / 0.116 | 0.111 / 0.119 | 38.054 / 43.645 | 40.479 / 43.624 |
| Cache handling | 0.037 / 0.039 | 0.038 / 0.038 | 6.847 / 7.668 | 6.809 / 7.053 |
| Native preparation and Hue IR optimization | 0.043 / 0.046 | 0.045 / 0.047 | 64.344 / 68.270 | 65.060 / 66.407 |
| Other backend emission | 0.060 / 0.062 | 0.068 / 0.071 | 78.509 / 87.970 | 26.049 / 26.288 |
| Cranelift lowering | 0.000 / 0.000 | 0.113 / 0.126 | 0.000 / 0.000 | 67.028 / 68.459 |
| Cranelift machine code | 0.000 / 0.000 | 0.504 / 0.515 | 0.000 / 0.000 | 432.904 / 441.288 |
| Object emission | 0.000 / 0.000 | 0.277 / 0.311 | 0.000 / 0.000 | 4.672 / 5.020 |
| C compile | 48.840 / 51.292 | 47.378 / 49.392 | 564.586 / 592.780 | 0.000 / 0.000 |
| Link | 57.932 / 63.278 | 32.952 / 33.494 | 65.100 / 67.763 | 39.880 / 43.468 |
| Publish | 0.523 / 0.589 | 0.508 / 0.626 | 0.785 / 0.807 | 0.493 / 0.550 |
| **Total** | 162.737 / 174.700 | 124.916 / 135.267 | 1,114.333 / 1,151.198 | 967.622 / 997.287 |

Pure Cranelift builds report zero C source bytes and C compiler invocations. Clamp compiles two C units under Cranelift and three under the C backend. Header extraction remains a shared cost. On the larger pure run, Cranelift machine-code generation is its largest measured phase. On Windows, the Cranelift backend calls LLD directly, while the C backend starts Clang's linker driver. Both code generation and linker invocation affect the total.

### Artifacts and sampled memory

Each cell gives the median sampled peak process-tree RSS in MiB, then the executable size in KiB. The byte counts for all object files, staged source and final outputs are also included in the harness JSON.

| Workload | Lines | Dev C | Dev Cranelift | Release C | Release Cranelift |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mixed clamp | 48 | 76.9 / 53.5 | 39.4 / 53.5 | 50.8 / 53.0 | 46.9 / 53.5 |
| Pure loop kernel | 75 | 43.7 / 54.0 | 14.9 / 53.5 | 43.5 / 54.0 | 15.2 / 53.5 |
| Pure telemetry | 113 | 43.9 / 54.5 | 14.9 / 53.5 | 43.1 / 53.5 | 14.6 / 54.0 |
| Pure telemetry | 10,148 | 52.9 / 236.0 | 36.5 / 111.5 | 56.1 / 94.0 | 36.8 / 142.0 |
| Pure telemetry | 101,417 | 324.1 / 1,970.5 | 276.3 / 725.0 | 347.5 / 552.5 | 276.9 / 1,027.5 |

### Runtime kernel

Each executable performs 1,048,576 arithmetic updates and returns the reference model's result. Process wall times include launch and use 21 runs per cell. Treat these as end-to-end sample runtimes. Short functions require in-process timing for accurate instruction-level comparisons.

| Profile | C median / p95 (ms) | Cranelift median / p95 (ms) |
| --- | ---: | ---: |
| Dev | 11.67 / 24.52 | 6.04 / 19.04 |
| Release | 5.34 / 18.87 | 6.27 / 19.06 |

The release hot transform is scalar in both binaries. Clang emitted `lea`, `sub` and `cmovge`. Cranelift emitted scalar arithmetic and a `cmp`/`jg` branch, with frame and register saves. Release C had the lower observed process runtime on this fixture. This workload provides no SIMD result.
