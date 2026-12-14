# Bounded data-stack arrays

The [benchmark](../tools/src/bin/hue-bench-data-stacks.rs) constructs two four-element `u32` arrays per step, fills growable arrays in alternating order, and sends both initialized views to one checked checksum function. It runs 1,048,576 steps and checks each executable against an independent reference checksum. Heap allocation refusal fails the run with exit code 251. The timed executions completed successfully.

| Storage | Backing for the two arrays | Heap requests per successful step |
| --- | --- | ---: |
| `[u32; 4]` | 32 bytes of fixed inline storage before backend optimization | 0 |
| `[u32]` from `data_stack(4)` | 32 bytes of reserved static backing, reused for each sequential call | 0 |
| `@[u32]` | 32 bytes requested after both arrays reach capacity four | 2 |

The backing sizes exclude descriptors, calling convention storage, page rounding and allocator metadata. Hue's `check --memory` reports both verified data-stack regions at 16 bytes each. The heap variant releases both buffers on return. Its counts follow from the generated allocation paths. The harness samples compiler working set. It leaves runtime working set, total virtual reservation, isolated append latency and isolated scope-exit latency unmeasured.

## Windows x64 results

Windows 10 Pro 22H2, Intel Core i9-9900K, 64 GiB RAM, Rust 1.97.1, release-built Hue compiler, bundled Clang and LLD. Each case discards one warmup, takes 11 samples, and rotates case order. `--clean` disables proof snapshots. Filesystem caches remain warm. Executables are timed separately from compilation. Process cycles include startup. Compiler RSS is sampled across the compiler process tree.

| Storage | Profile | Backend | Build ms p50 / p95 | Run ms p50 / p95 | Process cycles millions p50 / p95 | Compiler RSS MiB p50 / p95 | EXE bytes |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| Fixed | Dev | C | 144.07 / 158.47 | 32.00 / 33.51 | 109.24 / 113.66 | 41.11 / 44.45 | 55,808 |
| Fixed | Dev | Cranelift | 52.64 / 87.29 | 28.57 / 29.02 | 96.80 / 97.45 | 11.06 / 26.01 | 55,808 |
| Fixed | Release | C | 159.85 / 170.55 | 9.43 / 9.85 | 28.24 / 29.03 | 44.34 / 47.53 | 55,808 |
| Fixed | Release | Cranelift | 51.37 / 69.52 | 24.03 / 24.45 | 80.72 / 81.68 | 26.11 / 26.37 | 55,808 |
| Data stack | Dev | C | 144.26 / 177.69 | 31.16 / 32.12 | 106.26 / 109.60 | 40.07 / 44.00 | 56,320 |
| Data stack | Dev | Cranelift | 61.55 / 81.54 | 23.06 / 23.29 | 77.00 / 77.75 | 14.04 / 26.54 | 55,808 |
| Data stack | Release | C | 163.13 / 183.16 | 9.44 / 10.34 | 28.14 / 31.25 | 39.43 / 47.45 | 55,808 |
| Data stack | Release | Cranelift | 54.27 / 72.19 | 16.53 / 17.01 | 53.78 / 54.77 | 25.94 / 26.82 | 55,296 |
| Heap | Dev | C | 155.34 / 162.70 | 139.31 / 149.43 | 494.82 / 532.08 | 41.09 / 44.80 | 58,368 |
| Heap | Dev | Cranelift | 61.26 / 71.66 | 122.38 / 132.84 | 433.29 / 471.89 | 23.65 / 26.58 | 57,344 |
| Heap | Release | C | 172.63 / 181.95 | 101.47 / 104.18 | 358.86 / 367.18 | 43.84 / 49.09 | 56,320 |
| Heap | Release | Cranelift | 52.66 / 77.56 | 182.93 / 186.12 | 651.56 / 663.53 | 26.50 / 26.98 | 57,344 |

A separate seven-sample repetition of the release Cranelift heap case completed in 117.67 / 125.95 ms. The allocation-heavy result varied across runs. The bounded variants completed substantially faster in this short-lived two-buffer workload.

| Data-stack build phase (ms p50 / p95) | C dev | Cranelift dev | C release | Cranelift release |
| --- | ---: | ---: | ---: | ---: |
| Source loading | 0.11 / 0.13 | 0.12 / 0.17 | 0.12 / 0.13 | 0.12 / 0.14 |
| Lexing | 0.03 / 0.04 | 0.03 / 0.04 | 0.03 / 0.04 | 0.03 / 0.03 |
| Parsing | 0.12 / 0.15 | 0.13 / 0.28 | 0.13 / 0.15 | 0.12 / 0.14 |
| Resolution | 0.07 / 0.08 | 0.07 / 0.10 | 0.07 / 0.07 | 0.07 / 0.09 |
| Type checking and typed IR | 0.24 / 0.29 | 0.25 / 0.38 | 0.24 / 0.27 | 0.24 / 0.27 |
| Verification | 1.45 / 1.52 | 1.17 / 1.96 | 1.45 / 1.49 | 1.18 / 1.19 |
| Hue IR optimization | 0.15 / 0.15 | 0.14 / 0.19 | 0.15 / 0.17 | 0.14 / 0.14 |
| Native lowering | — | 0.23 / 0.25 | — | 0.23 / 0.25 |
| Clang or Cranelift machine code generation | 58.94 / 64.12 | 1.37 / 1.48 | 70.04 / 77.47 | 1.83 / 1.89 |
| Cranelift object emission | — | 0.30 / 0.35 | — | 0.30 / 0.42 |
| Linking | 69.33 / 74.46 | 39.56 / 42.69 | 71.22 / 78.34 | 39.83 / 44.34 |

Linking accounted for most of the Cranelift build. The release C backend produced similar runtime results for fixed and data-stack storage. The heap paths include two hosted allocation requests and two releases per step.

The Cranelift object regression checks separate aligned BSS symbols, zero allocator imports, zero native stack slots for the backing, zero capacity branches for proven pushes, and byte-identical objects when removing a proven assertion. Disassembly of the release workload's `step` shows two address loads through the Windows reference pointers, eight direct element stores, and one call to the checksum. The linked Windows CRT supplies its own imports. `step` contains no allocation call or capacity branch.

A separate 11-sample C backend repeat used the final pointer-and-length header with capacity kept as a constant. Dev build and run were 150.58 / 207.07 ms and 30.41 / 30.73 ms. Release build and run were 166.35 / 212.67 ms and 9.29 / 11.48 ms. Those runs sampled 41.63 / 44.18 MiB compiler working set in dev and 44.11 / 47.44 MiB in release. Link variability limits any build-speed conclusion from the header change.

### Warm and edited proof snapshots

Separate dev Cranelift runs reuse one primed snapshot per case. The edit changes a checksum input inside `step` and keeps its interface stable. Each sample compiles and links a new executable, and its exit code still matches the reference.

| Storage | Source | Build ms p50 / p95 | Verification ms p50 / p95 | Cache handling ms p50 / p95 | Median proof hits |
| --- | --- | ---: | ---: | ---: | ---: |
| Fixed | Unchanged | 49.57 / 65.86 | 0.01 / 0.01 | 1.06 / 1.33 | 8 / 8 |
| Data stack | Unchanged | 50.21 / 65.51 | 0.01 / 0.01 | 1.07 / 1.16 | 8 / 8 |
| Heap | Unchanged | 50.62 / 67.86 | 0.01 / 0.01 | 1.07 / 1.08 | 8 / 8 |
| Fixed | Edited | 70.30 / 84.56 | 0.10 / 0.11 | 4.25 / 14.41 | 7 / 8 |
| Data stack | Edited | 69.61 / 91.31 | 0.11 / 0.12 | 3.82 / 19.44 | 7 / 8 |
| Heap | Edited | 71.77 / 89.73 | 0.20 / 0.21 | 4.00 / 15.60 | 7 / 8 |

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-data-stacks -- --hue D:/path/to/portable/hue.exe --rss
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-data-stacks -- --hue D:/path/to/portable/hue.exe --rss --profiles dev --backends cranelift --proof-cache
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-data-stacks -- --hue D:/path/to/portable/hue.exe --rss --profiles dev --backends cranelift --proof-cache --edit
```

## Matched standalone C and Rust

The [comparison harness](../tools/src/bin/hue-bench-data-stacks-baselines.rs) uses the same 1,048,576-step
workload, inputs, append order, two initialized slices, and optional result.
Every launch matched the independent reference checksum of 194. The
[C](data_stack_baseline.c) and [Rust](data_stack_baseline.rs) data-stack
variants reset a local length over two independent 16-byte static buffers.
Their heap variants call the same hosted `realloc` and `free` with two requests
and reverse-order cleanup per successful step. Rust uses a `no_std` object
and the same C entry driver. Its raw accesses rely on the benchmark's four
initialized elements and sequential calls. Hue checks those properties.

The C dev and release flags match Hue's generated-C flags, `-O0` and
`-O2 -fno-inline`. Rust uses `-C opt-level=0` or `-C opt-level=2` with explicit
non-inlining at the workload's function boundaries. The build column includes
the compiler and linker processes. Rust uses separate invocations for object
emission and Clang linking. Each case has 11 samples after one warmup. The
data-stack cases repeat the same protocol with an address-and-length header.

| Language | Storage | Profile | Build ms p50 / p95 | Run ms p50 / p95 | Process cycles millions p50 / p95 | EXE bytes |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| C | Fixed | Dev | 113.99 / 141.77 | 19.17 / 20.26 | 63.48 / 66.07 | 55,296 |
| C | Fixed | Release | 134.27 / 137.34 | 9.41 / 9.73 | 28.50 / 29.09 | 56,320 |
| C | Data stack | Dev | 114.98 / 124.11 | 24.14 / 27.81 | 81.25 / 94.61 | 55,808 |
| C | Data stack | Release | 136.01 / 140.44 | 9.40 / 9.59 | 28.27 / 29.12 | 56,320 |
| C | Heap | Dev | 113.91 / 120.22 | 120.58 / 123.87 | 428.10 / 440.45 | 55,808 |
| C | Heap | Release | 134.79 / 141.74 | 101.59 / 109.10 | 359.80 / 386.94 | 56,320 |
| Rust | Fixed | Dev | 171.80 / 178.67 | 19.61 / 25.65 | 64.67 / 86.47 | 57,344 |
| Rust | Fixed | Release | 184.19 / 196.66 | 9.18 / 11.16 | 26.85 / 34.41 | 55,296 |
| Rust | Data stack | Dev | 176.29 / 182.40 | 24.20 / 24.74 | 81.77 / 82.05 | 57,856 |
| Rust | Data stack | Release | 185.15 / 194.84 | 8.87 / 9.34 | 26.40 / 27.25 | 55,808 |
| Rust | Heap | Dev | 179.58 / 182.89 | 133.40 / 139.63 | 473.94 / 496.58 | 58,880 |
| Rust | Heap | Release | 204.51 / 211.45 | 102.01 / 105.07 | 361.40 / 372.40 | 56,320 |

Standalone release fixed and bounded data-stack variants finish in about
9 ms. Repeated heap requests bring both standalone release medians to about
102 ms. These figures cover this kernel on the measured Windows x64 host
with Clang 23.1.7 and rustc 1.97.1. A comparable Goose run remains open.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-data-stacks-baselines -- --clang D:/path/to/portable/libexec/llvm-mingw/bin/clang.exe
```

Pass `--hue D:/path/to/portable/hue.exe` to interleave same-session Hue builds
and launches with both standalone baselines.
