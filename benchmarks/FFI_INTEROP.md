# Clean FFI builds

Run [hue-bench-ffi-interop](../tools/src/bin/hue-bench-ffi-interop.rs) with the portable compilers from before and after the FFI change. Both measured compilers used the same bundled Clang 23.1.7 and LLD. The host was Windows 10 Pro x64 build 19045 with an Intel Core i9-9900K and 64 GiB RAM. The compilers themselves were built with Rust 1.97.1 in release mode. The timed applications used Hue's development profile.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-ffi-interop -- --before C:/toolchains/hue-before/hue.exe --after C:/toolchains/hue-after/hue.exe --runs 11
```

If you only have the current compiler, use `--after-only --after PATH` instead of `--before PATH --after PATH`. This runs the current cases without the historical comparison.

Each case warms once and then builds with `--clean` in 11 fresh CLI processes. The order rotates between iterations. Windows filesystem caches stay enabled. Wall time includes compiler launch through binary publication. Every build is followed by execution and an exit-status check outside the timed interval. Values are median / nearest-rank p95 in milliseconds. With 11 samples, p95 is the largest measured value.

The pure Hue control returns zero. The matched [C import](../examples/c_imports/) tests the existing header, compiled C source, trusted call, and inline C. Its old and new source differ only in the declaration spelling. The [DLL case](../examples/ffi_windows/) calls `GetDoubleClickTime` in the system's `user32.dll`. The [callback and export case](../examples/ffi_round_trip/) calls a Hue function through a C callback and checks the renamed export through the Windows loader before calling it.

| Case | Backend | Wall | Header extraction | Resolve | Type | Verify | Codegen | Link |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pure Hue, before | C | 126.22 / 212.67 | 0 / 0 | 0.062 / 0.095 | 0.069 / 0.096 | 0.045 / 0.067 | 50.97 / 89.21 | 67.24 / 109.04 |
| Pure Hue, after | C | 126.31 / 175.47 | 0 / 0 | 0.063 / 0.087 | 0.077 / 0.119 | 0.046 / 0.062 | 51.05 / 71.28 | 66.72 / 92.70 |
| Pure Hue, before | Cranelift | 46.23 / 78.18 | 0 / 0 | 0.061 / 0.131 | 0.069 / 0.097 | 0.045 / 0.160 | 0.32 / 0.83 | 37.53 / 62.75 |
| Pure Hue, after | Cranelift | 46.77 / 72.13 | 0 / 0 | 0.062 / 0.088 | 0.074 / 0.098 | 0.046 / 0.060 | 0.32 / 0.45 | 37.95 / 59.65 |
| C import, before | C | 177.77 / 326.06 | 42.61 / 102.24 | 0.287 / 0.523 | 0.151 / 0.246 | 0.126 / 0.194 | 57.50 / 118.26 | 68.36 / 95.12 |
| C import, after | C | 175.98 / 524.14 | 41.58 / 54.11 | 0.296 / 0.454 | 0.159 / 0.173 | 0.129 / 0.155 | 57.92 / 87.71 | 67.66 / 369.49 |
| C import, before | Cranelift | 143.55 / 215.58 | 39.39 / 57.77 | 0.290 / 0.478 | 0.157 / 0.217 | 0.128 / 0.180 | 57.64 / 88.54 | 37.59 / 56.67 |
| C import, after | Cranelift | 140.51 / 204.30 | 40.65 / 45.70 | 0.296 / 0.353 | 0.158 / 0.194 | 0.127 / 0.162 | 52.20 / 87.06 | 37.02 / 58.86 |
| Windows DLL | C | 126.16 / 141.47 | 0 / 0 | 0.063 / 0.085 | 0.120 / 0.127 | 0.100 / 0.102 | 50.75 / 56.39 | 66.90 / 77.11 |
| Windows DLL | Cranelift | 46.98 / 63.72 | 0 / 0 | 0.064 / 0.084 | 0.118 / 0.179 | 0.101 / 0.159 | 0.36 / 0.52 | 38.14 / 51.60 |
| C callback and export | C | 519.77 / 744.74 | 37.83 / 51.98 | 0.288 / 0.493 | 0.156 / 0.183 | 0.133 / 0.172 | 403.74 / 588.28 | 67.49 / 91.64 |
| C callback and export | Cranelift | 486.98 / 855.96 | 40.10 / 63.45 | 0.286 / 0.533 | 0.155 / 0.231 | 0.130 / 0.142 | 398.57 / 579.14 | 38.68 / 222.69 |

All 132 measured executables exited successfully. The matched C import's median verification stayed near 0.13 ms on both backends. Whole-build medians moved by under 4 ms, with much wider variation in the slowest builds. The DLL case adds no C header extraction and Cranelift invokes no C compiler for it. The callback and export fixture compiles a C file that includes `<windows.h>` for its loader checks. Its median C compilation is about 400 ms. These figures measure the clean build, with execution used as a correctness check.
