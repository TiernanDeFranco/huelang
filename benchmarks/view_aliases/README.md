# Overlapping array views

Compare a single verified Hue kernel with equivalent low-level C and Rust. All three operate on four initialized `i32` elements, with views over elements `0..3` and `1..4`. They access the shared element through both views, update the backing cells and return the value seen through the left view. The Rust kernel uses raw pointers so its two views may alias. The C kernel uses ordinary pointers.

Run from the repository root on Windows x64 with an extracted Hue toolchain, GNU `objdump`, and the Rust development toolchain. Point `--clang` to the Clang executable inside the Hue toolchain. The runner builds Hue's current native emitter from the repository.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-view-aliases -- `
  --clang C:/tools/Hue/libexec/llvm-mingw/bin/clang.exe `
  --objdump C:/msys64/mingw64/bin/objdump.exe --samples 21
```

Hue and C use bundled Clang with `-O2 -fno-inline`. Rust uses `rustc -C opt-level=2 -C panic=abort` to emit a Windows x64 object. Each kernel uses the same symbol. Bundled LLD links it against the same precompiled C driver object and discards unused sections. Separate objects and disabled link-time optimization keep the kernel call in the timed loop. The driver checks the result and all four backing cells after each run. It measures the loop with `QueryPerformanceCounter` and rotates the sample order. The figures include the loop and native call overhead. Build time and process startup are outside the recorded interval.

The report includes each kernel's machine instructions. The runner also checks that two `#assert` operations exist in Hue's typed IR and that removing them leaves both the emitted C and its header byte-identical. The benchmark covers this small fixed-range kernel and the measured release flags.

## Measured run

Windows 10 Pro 19045 x64, Intel Core i9-9900K, Clang 23.1.7, and rustc 1.97.1. Each sample ran 50 million calls. Median and nearest-rank p95 use 21 samples per kernel.

| Kernel | Median | p95 | Median per call |
| --- | ---: | ---: | ---: |
| Hue | 59.836 ms | 60.438 ms | 1.197 ns |
| C | 59.856 ms | 60.396 ms | 1.197 ns |
| Rust | 59.841 ms | 60.378 ms | 1.197 ns |

All three kernels emitted the same six x64 instructions. They load the old shared value, update the backing cells, and return the new value. The kernel contains no calls, conditional branches, or runtime proof and alias bookkeeping.

```asm
mov %edx,%eax
mov 0x4(%rcx),%edx
movl $0xa,(%rcx)
mov %eax,0x4(%rcx)
mov %edx,0xc(%rcx)
ret
```
