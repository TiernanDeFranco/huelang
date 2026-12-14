# Native memory elision

The [harness](../tools/src/bin/hue-bench-memory-elision.rs) expands the [scalar alias example](../examples/memory_elision/main.hue) into a 120-line program with twelve functions. Each run checks that `calculate` returns 15 and calls the branching `mix` kernel 16,777,216 times. The independent Rust reference checks the final result. The sequence settles into the same branch after its first iteration, so this measures a predictable control flow workload.

Both variants run mandatory verification with the same release-built Hue CLI. `--no-storage-elision` keeps the tested storage promotions from running and preserves the other native optimizations. Each profile rotates through four cases, discards one warmup and measures eleven clean builds. Runtime timings use unchanged executables with their own warmup. Operating-system file caches remain warm. Process cycles and runtime include startup. Compiler RSS samples the process tree every 2 ms and can miss short peaks.

Measurements used Windows 10 Pro x64, an Intel Core i9-9900K, 64 GiB RAM, Rust 1.97.1 and the bundled Windows Clang and linker. The measured Hue CLI SHA-256 was `48dd755c298346ae916dfcd3608a47d21b45ddaddeeb9b05ea9ec2ef59aa6216`.

## Timings and memory

| Profile | Backend | Storage elision | Clean build ms p50 / p95 | Run ms p50 / p95 | Process cycles millions p50 / p95 | Build RSS MiB p95 | EXE bytes |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| Development | Cranelift | Off | 70.24 / 148.27 | 69.77 / 71.87 | 244.70 / 251.65 | 26.06 | 55,296 |
| Development | Cranelift | On | 60.50 / 92.86 | 72.30 / 72.66 | 253.45 / 254.37 | 26.10 | 55,296 |
| Development | C | Off | 155.67 / 218.24 | 199.62 / 200.52 | 711.99 / 713.17 | 44.63 | 57,856 |
| Development | C | On | 160.48 / 262.92 | 192.45 / 192.99 | 685.59 / 687.08 | 44.70 | 57,856 |
| Release | Cranelift | Off | 58.09 / 72.57 | 67.62 / 67.97 | 237.39 / 238.28 | 26.44 | 55,296 |
| Release | Cranelift | On | 50.85 / 71.48 | 72.03 / 72.42 | 252.64 / 253.35 | 26.29 | 55,296 |
| Release | C | Off | 154.63 / 176.61 | 29.60 / 29.86 | 100.57 / 101.24 | 44.00 | 54,784 |
| Release | C | On | 155.94 / 176.53 | 29.54 / 29.86 | 100.21 / 100.73 | 43.98 | 54,784 |

A separate series of eleven clean frontend-only checks took **8.20 / 9.22 ms** wall-clock and **0.205 / 0.287 ms** in verification. Across matched native build cases, verification medians ranged from 0.19 to 0.20 ms. Native Hue IR optimization took 0.13 to 0.14 ms median. Link medians ranged from 38 to 41 ms for Cranelift and 68 to 76 ms for C. Build variation exceeds the change in optimizer time.

Storage promotion reduced development C runtime by 3.6%. Release C emitted matching `calculate` and `mix` instructions before and after. Cranelift runtime increased by 3.6% in development and 6.5% in release on this workload, despite emitting fewer instructions and removing local stack traffic. This run establishes a structural memory-operation win with mixed runtime results.

## Generated instructions

| Profile | Backend | `calculate` instructions off → on | `mix` instructions off → on |
| --- | --- | ---: | ---: |
| Development | Cranelift | 13 → 6 | 19 → 11 |
| Development | C | 13 → 3 | 32 → 22 |
| Release | Cranelift | 10 → 6 | 17 → 11 |
| Release | C | 2 → 2 | 6 → 6 |

Counts include ABI prologues and exclude alignment padding. Promoted Cranelift `calculate` returns the immediate 15 without reserving a local stack slot. Promoted `mix` uses registers for the value and updates. Its explicit payload loads and stores fall from six to zero in development and four to zero in release. The Cranelift IR has no storage slot or pointer operation for either promoted local. C still spills scalars in development mode and removes the pointer indirection. Release Clang independently erases the storage in this fixture.

The two Cranelift builds differ in code placement. After normalizing call target addresses, the instruction sequences in `main`, `step` and all eight batches match. The hot batch and kernel symbols move by 31 bytes in development and 22 bytes in release. Both `mix` variants use the same conditional and unconditional branch encoding widths. Code placement and register dependencies vary together in this comparison.

## Alignment probe

A separate scratch Cranelift build used 32-byte function alignment. Disassembly confirmed aligned entries and matching instruction sequences within each storage mode, apart from relocated call targets and padding. Eleven interleaved timed launches per case used the same fixture, reference and profiles. The executable size stayed at 55,296 bytes. The scratch compiler SHA-256 was `ca2e75b318ff3dd668459f079781b3aa1b5f34b25a72d8dbdc08a9da6a732965`.

| Profile | Alignment | Off run ms p50 / p95 | On run ms p50 / p95 | Off → on median cycles millions |
| --- | --- | ---: | ---: | ---: |
| Development | Packed | 69.32 / 70.84 | 72.02 / 72.48 | 243.15 → 252.98 |
| Development | 32-byte | 69.11 / 82.06 | 72.23 / 87.35 | 242.29 → 253.43 |
| Release | Packed | 67.69 / 68.55 | 72.00 / 72.56 | 237.48 → 252.87 |
| Release | 32-byte | 67.77 / 81.15 | 72.08 / 85.01 | 237.36 → 253.12 |

The runtime gap persisted with 32-byte function alignment. The two aligned variants still placed `mix` and `step` at different offsets within 64-byte lines. The cause remains open.

## Reproduce the production comparison

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-memory-elision -- --hue C:/path/to/portable/hue.exe --depth 8 --samples 11 --rss --artifacts target/mem-dev
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-memory-elision -- --hue C:/path/to/portable/hue.exe --depth 8 --samples 11 --rss --release --artifacts target/mem-release
hue check target/mem-dev/main.hue --clean --timings --json
hue ir target/mem-dev/main.hue --cranelift --no-storage-elision
hue ir target/mem-dev/main.hue --cranelift
objdump -d target/mem-dev/cranelift-promoted.exe
```
