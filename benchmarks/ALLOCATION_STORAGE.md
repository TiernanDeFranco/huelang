# Allocation and static storage benchmark

The runner builds small native programs that perform the same operations in Hue, C, Rust, Zig and Odin. The batch graph repeats each leaf eight times per level. At depth seven the executable performs 2,097,152 leaf operations while Hue checks bounded individual functions. Each result is checked against an independent Rust checksum.

| Workload | One leaf |
| --- | --- |
| Static storage | Read and update a process-lifetime `u32`, then compute the next input from the stored value. The sequence is single-threaded. |
| Hosted heap | Request four initialized bytes from the host allocator and branch on refusal. Transfer the owner into a separate function, read it, and release it. |
| Inline arena | Construct 64 initialized bytes aligned to 16 bytes. Reserve a chunk, write and read it, reset the arena and test that the old reservation is rejected. |

The inline arena fixture exercises generation-checked reservations in one arena instance per leaf. The workload includes ordinary admission and epoch checks. ABI layout, startup and compiler-provided language checks can differ across release profiles.

Hue's x64 layout checks report an 80-byte arena with 16-byte alignment, including 64 bytes of inline payload. A reservation is 24 bytes and `Option<Reservation>` is 32 bytes. It names an offset, length and generation. The hosted scalar allocator uses one native pointer for `Option<@u32>`, with null representing refusal. These sizes exclude host allocator overhead and stack temporaries.

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-allocation-storage -- --hue PATH_TO_PACKAGED_HUE --cc PATH_TO_CLANG --rustc rustc --zig PATH_TO_ZIG --odin PATH_TO_ODIN --assembly-input target/alloc-assembly
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-allocation-storage -- --hue PATH_TO_PACKAGED_HUE --kind heap --explicit-heap --assembly-input target/alloc-assembly
```

Each case records clean compiler elapsed time, native process elapsed time including startup, peak sampled compiler process tree RSS, and linked executable size. The runner discards one warmup and checks every exit code. OS and language tool caches stay enabled. Compare the assembly inputs with `llvm-objdump -d` to inspect the kernel separately from the runtime startup code.


## Results on Windows x64

Intel Core i9-9900K, Windows 10 x64 build 19045. Hue used a packaged release compiler with the bundled Clang 23.1.7 and LLD. Comparison tools were Clang 23.1.7, Rust 1.97.1, Zig 0.15.2 and Odin dev-2025-12. The programs use Hue release, C `-O2 -fno-inline`, Rust `-C opt-level=2`, Zig `ReleaseFast` and Odin `-o:speed`. Seven measured samples per entry. Median and nearest-rank p95 are in milliseconds.

| Workload | Tool | Build ms median / p95 | Process ms median / p95 | Peak compiler RSS MiB | EXE bytes |
| --- | --- | ---: | ---: | ---: | ---: |
| Static | Hue C | 152.23 / 167.78 | 21.76 / 21.91 | 41.4 | 54,784 |
| Static | Hue Cranelift | 60.93 / 64.23 | 23.42 / 24.37 | 25.9 | 55,296 |
| Static | C | 134.22 / 138.51 | 22.02 / 23.73 | 34.4 | 54,784 |
| Static | Rust | 176.34 / 189.90 | 149.02 / 157.93 | 105.9 | 116,736 |
| Static | Zig | 156.93 / 187.51 | 149.15 / 151.51 | 109.0 | 5,120 |
| Static | Odin | 317.02 / 371.07 | 158.56 / 167.69 | 216.0 | 124,416 |
| Default heap | Hue C | 158.07 / 172.65 | 119.27 / 133.51 | 40.5 | 54,784 |
| Default heap | Hue Cranelift | 63.24 / 67.41 | 121.10 / 130.46 | 15.5 | 55,296 |
| Default heap | C | 144.99 / 150.58 | 119.93 / 122.33 | 54.1 | 54,784 |
| Default heap | Rust | 184.85 / 197.06 | 299.49 / 310.55 | 107.4 | 116,736 |
| Default heap | Zig | 235.44 / 275.66 | 120.70 / 123.20 | 121.3 | 172,032 |
| Default heap | Odin | 320.52 / 367.05 | 292.46 / 299.55 | 222.9 | 124,416 |
| Inline arena | Hue C | 184.68 / 206.11 | 41.35 / 42.45 | 50.1 | 55,296 |
| Inline arena | Hue Cranelift | 92.84 / 95.13 | 141.68 / 154.35 | 28.4 | 57,344 |
| Inline arena | C | 148.67 / 150.33 | 39.97 / 40.42 | 56.6 | 55,296 |
| Inline arena | Rust | 195.71 / 220.16 | 216.26 / 218.85 | 112.9 | 117,248 |
| Inline arena | Zig | 173.86 / 217.91 | 45.56 / 48.91 | 110.4 | 5,632 |
| Inline arena | Odin | 339.77 / 357.66 | 226.36 / 235.65 | 218.8 | 124,928 |
| Explicit Heap | Hue C | 190.48 / 192.56 | 119.05 / 130.23 | 45.7 | 54,784 |
| Explicit Heap | Hue Cranelift | 87.05 / 97.38 | 119.44 / 125.08 | 24.3 | 55,296 |

Default and explicit `Heap` produce byte-identical `.text` sections for each Hue backend. Resolving the explicit provider requires loading and checking `std`, which adds frontend work in this small otherwise self-contained program. Selection adds no native dispatch to this path.

The Cranelift dump of the scoped example shows two static specializations of the same allocating helper. `Refuse` returns the null option and `Heap` emits a direct request for storage, a null branch and an initializing store. Cleanup still uses the hosted release routine for an owner moved out of a `Heap` scope. [Scoped allocation example](../examples/scoped_allocation/)

In the static leaf, Hue C output uses seven instructions with direct RIP-relative reads and writes. Cranelift uses fifteen including frame setup and symbol-address loads. Both issue ordinary typed accesses. The arena leaf reserves 144 bytes of stack in the C build and 448 bytes in the Cranelift build, with an observed 80-byte `memmove` in the direct backend. These are costs of the current aggregate lowering. The arena operation itself uses inline backing and includes its generation guard.

The process-time column includes first launch after a build. It is a measure of end-to-end executable time, with runtime startup and tool cache conditions. The C and Cranelift timings expose different lowering costs on these particular fixtures.
