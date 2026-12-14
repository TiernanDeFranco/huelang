# Borrowed trait dispatch benchmark

Run from the project root with a Hue CLI staged beside the native toolchain.

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-trait-dispatch -- --hue PATH_TO_HUE --rustc rustc --depth 6 --samples 7 --rss --assembly-input target/trait-dispatch-assembly
```

The benchmark generates release programs for Hue C, Hue Cranelift and Rust LLVM. Each program walks eight scores in insertion order. The concrete version uses one element type in contiguous storage and a statically bound generic slice. The borrowed version alternates two concrete types and reads the same scores through trait descriptors. The concrete types place their score fields at different offsets to keep their method loads distinct. Hue and Rust process the same sequence using the same unsigned bit operations. An independent Rust reference checks the process exit checksum for each sample and detects reversed traversal for this fixture.

Each generated batch level makes eight calls to its predecessor. Depth six performs 262,144 walks and 2,097,152 element visits in source order. No collection grows during traversal. Both versions use stack storage for the fixture, and borrowed dispatch does not request per-element heap allocation. The benchmark compares the current borrowed and concrete native paths. Owning layout strategies require a separate benchmark.

Each row discards one warmup, then records seven clean builds and executable runs. The process timer includes launch and exit. Windows process cycle counts record CPU work for the process, including startup. The sampled compiler memory includes live child processes. Hue timing JSON splits frontend, verification, lowering and linking. Rust build timing covers the full compiler process. These measurements describe the generated workload and toolchain. They include code generation and ABI differences as well as dispatch costs.

## Windows x64 results

Intel Core i9-9900K, Windows 10 Pro build 19045, 64 GiB RAM. Hue used its packaged release compiler and bundled Clang 23.1.7. Rust used `rustc 1.97.1 -C opt-level=2`. All 48 sampled and warmup executables returned the expected checksum of 130. Reversed order yields 230 in the reference.

Times and cycle counts are median / nearest-rank p95. Resident memory is sampled over the compiler process tree.

| Collection | Compiler | Build ms | Process wall ms | Process cycles, millions | Compiler MiB | EXE bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Concrete | Hue C | 161.95 / 166.53 | 21.44 / 21.71 | 18.62 / 19.25 | 44.1 / 45.3 | 55,296 |
| Concrete | Hue Cranelift | 48.93 / 58.60 | 23.20 / 24.58 | 22.65 / 24.13 | 26.1 / 26.6 | 55,808 |
| Concrete | Rust LLVM | 183.75 / 205.25 | 205.77 / 219.68 | 18.67 / 19.44 | 109.3 / 111.1 | 117,760 |
| Borrowed | Hue C | 147.01 / 170.69 | 22.77 / 23.12 | 22.16 / 22.94 | 44.8 / 46.1 | 56,320 |
| Borrowed | Hue Cranelift | 58.59 / 67.43 | 22.90 / 25.33 | 23.26 / 23.82 | 22.2 / 26.9 | 56,320 |
| Borrowed | Rust LLVM | 193.29 / 195.28 | 196.31 / 200.76 | 20.32 / 21.34 | 111.4 / 112.0 | 118,272 |

The larger Rust process wall times do not reflect proportional differences in CPU work for this fixture. CPU work and wall elapsed time measure different aspects of launching and executing the program. The cycle count comparison includes the different receiver layouts, method lowers and startup work. It does not isolate a cost per indirect instruction.

Selected Hue phase medians in milliseconds. Raw benchmark JSON includes load, lexing, parsing, name resolution, optimization, emission and remaining driver costs.

| Collection | Backend | Type check | Verify | Lower | Native generation | Link |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Concrete | C | 0.323 | 0.337 | — | 66.186 Clang | 66.196 |
| Concrete | Cranelift | 0.321 | 0.316 | 0.215 | 1.594 | 37.192 |
| Borrowed | C | 0.350 | 0.280 | — | 69.174 Clang | 65.825 |
| Borrowed | Cranelift | 0.356 | 0.308 | 0.245 | 1.819 | 38.197 |

Cranelift IR contains eight `call_indirect` instructions in the descriptor walk and zero in the concrete graph. Win64 disassembly of `hue_f0` shows the eight indirect calls in both borrowed binaries. The C backend calls the typed adapter selected by the table entry, and each adapter compiles to a tail jump to the concrete implementation in this fixture. Both concrete binaries use eight direct calls to `hue_f7` in the generic walk `hue_f8`.

```powershell
llvm-objdump --disassemble-symbols=hue_f0 target/trait-dispatch-assembly/borrowed-descriptors-hue-cranelift.exe
llvm-objdump --disassemble-symbols=hue_f8 target/trait-dispatch-assembly/concrete-slice-hue-cranelift.exe
```
