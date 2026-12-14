# Native milestone measurements

Measured on Windows 10 x64 build 19045, Intel Core i9-9900K, 8 cores, 16 logical processors and 64 GiB RAM. Timings use release-built compiler executables. Build profiles refer to emitted programs. These are matched fixtures with checked exit codes. OS caches stayed enabled. The build timer includes process launch and linking. Sampled process-tree RSS can miss short peaks and can count shared pages more than once.

## Clean builds and proof-assisted edits

The wide-record fixture has 5,192 lines, 96 functions that each read all 48 fields, and one caller. The 10,148-line fixture has modular telemetry transforms with verified scalar contracts. The old compiler is the previous portable release. The middle column includes shared layout calculation and the new frontend features. The final compiler additionally hashes each immutable record definition once, including its layout and the shape and visibility of its fields.

All rows use Cranelift development output. Times show median / p95 in milliseconds over seven trials after two warmups.

| Workload | Previous packaged compiler | Shared layout | Final |
| --- | ---: | ---: | ---: |
| 5,192 lines, clean | 114.64 / 124.39 | 114.15 / 116.12 | 111.93 / 119.36 |
| 5,192 lines, one edit | 168.16 / 212.23 | 191.91 / 214.81 | 148.36 / 174.11 |
| 10,148 lines, clean | 157.14 / 189.16 | 148.01 / 168.52 | 144.16 / 170.03 |
| 10,148 lines, one edit | 179.02 / 209.61 | 179.07 / 217.03 | 182.62 / 188.82 |

Wide-record cached edits hit 96 of 97 proofs throughout. Cache handling fell from 69.58 to 23.87 ms after the hashing change. Verification took 0.38 ms, down from 3.27 ms clean. Precomputed offsets reduced clean Cranelift lowering from 3.62 to 2.82 ms. The 10,148-line edit reused 1,016 of 1,017 proofs, with 29.92 ms cache handling and 0.95 ms verification. Whole native rebuilds still linked and emitted fresh code. Clean checks had lower total wall time on both fixtures.

Five clean development builds of the 101,417-line telemetry fixture measured 988.17/991.54 ms with Cranelift and 1,145.94/1,173.56 ms with C. In the Cranelift build, verification took 42.61 ms median, lowering 66.92 ms, machine code generation 431.53 ms, and linking 42.36 ms. The largest sampled compiler process trees used 287.1 MiB and 330.6 MiB respectively. The two executables were 742,400 and 2,017,792 bytes. These figures describe that workload and target.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_HUE_EXE --workloads records,10000 --profiles dev --samples 7 --run-samples 1 --rss
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-cranelift-build -- --hue PATH_TO_HUE_EXE --workloads 100000 --profiles dev --modes clean --samples 5 --run-samples 1 --rss
```

## Verification and program behavior

The dynamic slice fill verified in four abstract states. Across 31 fresh checks, median / p95 was 6.37 / 7.25 ms wall time and 0.160 / 0.223 ms verification. Warm same-session verification took 0.0021 / 0.0025 ms, with both proofs reused. The prior package exhausted its proof budget at 769 states and rejected the fixture. The program is now accepted, so those checks have different outcomes. Removing its proof-only clauses leaves the emitted C and Cranelift object bytes identical. The runtime loop guard remains. [Reproduction and proof rules](../docs/SYMBOLIC_LOOPS.md)

Win64 release disassembly of the Cranelift fill body contains one `cmpq` / `jb` loop test, an indexed `movl` store, an increment and a back edge. There is no second check at the store site or runtime proof bookkeeping. This loop remains scalar.

Windows tests cover real allocator refusal, exactly-once destruction, overlapping views, stale facts after a write, erased proofs and layout parity. Linux x64 tests ran both backends and profiles on Ubuntu 24.04 WSL with GCC 13 and Clang 18. Each of the seven examples exited zero. [Scalar ownership](../examples/recoverable_heap/) · [Symbolic fill](../examples/symbolic_loop/) · [Scoped workers](../examples/parallel/) · [Native layout](../examples/native_layout/) · [Local C package](../examples/package_c/) · [Packed animation](../examples/packed_animation/) · [Inline scene](../examples/inline_scene/)

## Cross-language native builds

The [runner](../tools/src/bin/hue-bench-native-matrix.rs) generates a 64-step integer transform, runs it 150,000 times and checks each modified program against an independent reference checksum. Hue uses a trusted C harness to call the checked Hue kernel on the same thread. C and C++ use bundled Clang 23.1.7, `-O2` and `-fno-inline`; Hue uses the release profile for each backend. Both Rust comparisons use 1.97.0 nightly dated 2026-04-17 with `-C opt-level=2`, selecting LLVM or Cranelift. Zig 0.15.2 uses `ReleaseFast`, Odin `dev-2025-12` uses `-o:speed`, and Go 1.27.0 uses its standard compiler options. The kernels keep the same integer semantics. Backend optimizer settings and runtime startup differ. [Rust backend selection](https://doc.rust-lang.org/nightly/cargo/guide/build-performance.html) · [Zig releases](https://ziglang.org/download/) · [Odin release](https://github.com/odin-lang/Odin/releases/tag/dev-2025-12)

Each build row shows median / p95 milliseconds for seven measured trials after one warmup. Clean trials use new local directories. Edit trials reuse a directory and change one key, using Hue proof caching, Rust `-C incremental`, Zig's local artifact cache, or the regular compiler command for the other entries. Existing shared tool caches remain enabled. The run column reports median process wall time, including startup, for clean and edited outputs. It measures end-to-end delivery of 9.6 million transform steps and includes executable launch costs. Output bytes include local caches and debug files when emitted. Shared tool caches are excluded.

| Compiler | Clean build ms | Edited build ms | Clean peak RSS MiB | Process run ms, clean / edit | EXE bytes | Edited local output bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hue C | 154.2 / 155.8 | 155.9 / 162.5 | 60.8 | 47.0 / 30.1 | 55,296 | 57,395 |
| Hue Cranelift | 119.7 / 137.8 | 125.2 / 131.2 | 33.5 | 47.6 / 30.2 | 55,296 | 57,395 |
| C | 137.9 / 141.3 | 136.9 / 142.2 | 40.0 | 46.6 / 29.5 | 55,296 | 55,296 |
| C++ | 138.5 / 157.6 | 141.0 / 141.9 | 55.6 | 46.6 / 29.9 | 55,296 | 55,296 |
| Rust LLVM | 199.5 / 221.8 | 217.2 / 258.4 | 110.3 | 94.0 / 89.7 | 115,712 | 1,993,198 |
| Rust Cranelift | 166.5 / 169.5 | 187.0 / 196.4 | 101.3 | 97.6 / 610.1 | 117,248 | 1,975,562 |
| Zig | 192.9 / 206.9 | 198.1 / 211.7 | 115.4 | 86.8 / 83.1 | 5,120 | 98,806 |
| Odin | 324.3 / 348.0 | 325.2 / 350.8 | 218.2 | 102.0 / 98.1 | 124,416 | 124,416 |
| Go | 435.6 / 445.1 | 431.8 / 448.9 | 85.7 | 178.9 / 170.3 | 2,246,144 | 2,246,144 |

This workload exercises scalar code generation and mixed linking. Layout-heavy workloads, file and codec workloads, larger dependency graphs, and parallel workloads have different costs. The Rust Cranelift time increase on edit uses a different incremental configuration, and no machine-code cause was verified for that row.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-matrix -- --hue PATH_TO_HUE --cc PATH_TO_CLANG --rustc rustc --rust-cranelift --zig PATH_TO_ZIG --odin PATH_TO_ODIN --go go --runs 7
```

When Rust Cranelift is staged outside the local nightly installation, pass its version-matched DLL path after `--rust-cranelift`.
