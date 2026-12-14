# Growable trait arrays

The [benchmark](../tools/src/bin/hue-bench-growable-traits.rs) repeats the [verified growable shapes example](../examples/growable_shapes/main.hue) 262,144 times. Each repetition inserts five alternating circle and rectangle values, grows each of the owned and borrowed arrays from capacity four to eight, and checks that both ordered walks produce `12345`. The circle payload is one byte and the rectangle payload is 16-byte aligned. The Rust enum and boxed trait versions in [the matched Rust fixture](growable_traits.rs) use the same values, fallible vector growth, traversal order and checksums. The boxed variant uses Rust's ordinary `Box::new` for its five individual payloads. All timed executions completed successfully.

The Hue inline slot and Rust enum both occupy 32 bytes at alignment 16. The borrowed descriptor is 16 bytes. At the end of a successful repetition the Hue inline and Rust enum configurations have requested 384 live bytes across the two buffers. The Rust boxed layout has requested 291 live bytes, including its payloads. These capacities imply four allocation or resize requests per repetition for the inline and enum configurations and five more payload allocations for boxing. They exclude allocator metadata, temporary relocation storage and process overhead.

## Results

Windows 10 Pro x64, Intel Core i9-9900K, 64 GiB RAM and Rust 1.97.1. Hue used a release-built compiler with bundled Windows tools and `--release --clean`. Rust used a fresh `rustc -C opt-level=2` process. The harness rotates case order, discards one warmup and measures 11 clean builds. Launch timings use the final unchanged executables and their own warmup. Filesystem caches remain warm. Windows process cycles include work on the workload, allocator and process startup. Peak compiler RSS samples the compiler and child processes together.

| Configuration | Clean build ms p50 / p95 | Execute ms p50 / p95 | Process cycles millions p50 / p95 | Compiler RSS MiB p95 | EXE bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Hue C | 173.59 / 182.93 | 67.21 / 68.17 | 235.91 / 239.01 | 49.9 | 55,808 |
| Hue Cranelift | 55.62 / 77.05 | 79.75 / 81.66 | 280.38 / 288.38 | 27.4 | 60,416 |
| Rust enum | 257.76 / 260.37 | 72.73 / 73.87 | 256.02 / 260.50 | 117.1 | 118,784 |
| Rust boxed trait | 271.85 / 280.78 | 136.30 / 138.78 | 484.45 / 493.13 | 115.0 | 118,784 |

| Hue phase | C ms p50 / p95 | Cranelift ms p50 / p95 |
| --- | ---: | ---: |
| Verification | 0.93 / 0.94 | 0.91 / 1.44 |
| Shared IR optimizer | 0.30 / 0.32 | 0.32 / 0.49 |
| Native lowering | — | 0.42 / 0.62 |
| Clang compile or Cranelift machine code generation | 81.04 / 88.59 | 4.23 / 5.14 |
| Link | 66.73 / 73.57 | 38.55 / 41.28 |

Cranelift completed clean builds 3.12 times as fast as the Hue C backend by median time. The C backend completed the allocator and traversal workload in 67.21 ms versus 79.75 ms for Cranelift. Inline Hue and Rust enum configurations spent roughly half as many process cycles as the boxed Rust configuration in this short, allocation-heavy workload. Compiler, linker and allocator differences are included in these figures. The five-element workload measures repeated small collection growth. See [heterogeneous storage measurements](TRAIT_REPRESENTATIONS.md) for separate large-array locality and traversal experiments.

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-growable-traits -- --hue C:/path/to/portable/hue.exe --depth 6 --samples 11 --rss
```
