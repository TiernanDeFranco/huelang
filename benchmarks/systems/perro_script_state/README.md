# Perro-derived script state access (matched logical layout)

Based on `node_state_hotpaths.rs`, `rt_ctx/scripts.rs`, and `cns/script_collection.rs` at Perro pin `e0953ad0947f1f66f50d3ea3c49463de867b9d97`. This is **not** a whole-engine benchmark or the engine's erased `Box<dyn Any>` layout. Each language gets the same C-compatible typed record (`frame`, `hp`, `pos`), sparse/dense maps, full generation-bearing id and cached type token. Mutation changes the wrapping `frame` field only, to isolate access rather than conflate other gameplay math. The trusted FFI boundary is the C harness; Hue's internal typed access and dynamic lookup bodies verify independently.

Cases: 1,000, 10,000 and 50,000 repeated operations. Variants 0/1 typed owner direct read/mut; 2/3 cached slot read/mut; 4/5 one repeated non-owner fallback read/mut; 6/7 distinct non-owner fallback read/mut. Compare only the same variant, never owner/peer raw timing as proof of compiler superiority. Each executable validates missing/stale IDs, wrong cached slots, mismatched type tags, wrapping, and complete table equivalence; the checksum is matched across backends.

Run with a Windows Hue installation and bundled C toolchain: `hue build main.hue --backend cranelift --release --target-cpu native --clean --out state.exe`, then run `state.exe`. Also build with `--backend c`. For Rust, compile `ordinary.rs` using `rustc --edition=2021 --crate-type=staticlib --target x86_64-pc-windows-gnu -C opt-level=3 -C target-cpu=native -C panic=abort -o rust.a ordinary.rs`; append `int main(void){return run_state_bench();}` to a copy of `state_bench.c` and link that copy with rust.a using bundled Clang `--target=x86_64-w64-windows-gnu -O3 -march=native`.

Initial 50K calls (microseconds, five alternating executable pairs on i9-9900K):

| Case | Hue Cranelift | Hue C | Rust |
|---|---:|---:|---:|
| typed read | 191.064 | 59.948 | 59.941 |
| typed mutate | 181.313 | 60.008 | 60.000 |
| cached read | 193.443 | 131.893 | 96.003 |
| cached mutate | 227.450 | 169.502 | 73.345 |
| repeated peer read | 199.601 | 144.327 | 84.771 |
| repeated peer mutate | 240.389 | 169.944 | 95.807 |
| distinct peer read | 329.472 | 223.529 | 159.479 |
| distinct peer mutate | 367.900 | 249.839 | 166.975 |

Initial Cranelift IR retains calls from exported wrappers to tiny independently verified typed functions, which C and Rust inline. This gives a concrete next backend optimization target, not an assertion that one language is universally faster.
