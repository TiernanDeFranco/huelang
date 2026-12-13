# Hue

Hue is a systems language with explicit heap allocation, deterministic destruction, and a static Memory Checker. The Rust compiler exposes typed control flow and proofs, and can build executables for a verified, allocation-free host subset.

```hue
fn calculate() -> i32 {
    let mut numbers = [1, 2, 3];
    #assert[numbers.len() == 3];
    let a = &mut numbers[0];
    let b = &mut numbers[0];

    *a = 10;
    *b += 5;
    return *a;
}
```

Both pointers address the same live integer. The checker permits sequential writes through either pointer and verifies the return reads `15` before local cleanup. Use `@[1, 2, 3]` in an `@fn` body to select heap storage. Calls to an allocating interface use postfix `@`, as in `calculate@()`. Heap examples also need the separate allocation-success assumption.

Use a local `[T]` for heap-free growable scratch. Bounded storage grows inside a reserved region, and views survive append. [Data-stack rules](docs/DATA_STACKS.md) · [Mesh example](examples/data_stacks/)

Every `.hue` file is a module. Use `use` to bind names, `pkg` for package access, and `export` for dependent packages. The source tree and `hue.toml` determine module and dependency paths. [Modules and packages](docs/PACKAGES.md)

One root `hue.toml` configures the project and its packages. Run `hue build` for the default package, `hue build --all` for the project, or `hue run NAME` for a named executable. [Single-package example](examples/project_hello/) · [Multi-package example](examples/modules_and_packages/)

One Hue TextMate grammar powers syntax highlighting in VS Code and Shiki. [Editor setup and snippet rendering](editors/hue/README.md)

[Hue keyword reference](docs/KEYWORDS.md)

## Repository layout

- `crates/huec/src/` contains the Rust compiler. The root Cargo package preserves `cargo run -- …` and the `hue` CLI.
- `std/src/` contains the Hue standard library.
- `examples/` contains checked language demonstrations and separately labeled planned syntax.
- `tests/pass/`, `tests/fail/`, `tests/diagnostics/`, and `tests/incremental/` contain source regressions.
- Braced `contract` predicates and named proofs, `spec fn`, `#assert`, function requirements and guarantees, invariants, and memory predicates. [Proof contracts](docs/CONTRACTS.md) · [Example](examples/proof_driven/main.hue)
- `benchmarks/` contains benchmark recipes and recorded results. Cargo harnesses are in `benches/`.

## Build and check

For Windows x64, extract the [portable Hue ZIP](docs/PORTABLE_WINDOWS.md) and run `hue.exe` from the extracted folder. It includes the standard library and native build tools. The optional installer adds `hue` to your user PATH for commands like the ones below. Use a Rust toolchain that supports the 2024 edition when working on Hue itself. Save the sample as `main.hue`.

```powershell
cargo run -- check main.hue
hue build examples/native --out example.exe --timings
hue build examples/native --out example.exe --release
hue size example.exe
hue build examples/native_proofs --backend cranelift --out proofs.exe --timings
hue ir examples/native_proofs --optimized
hue ir examples/native_proofs --cranelift --release
hue build examples/inline_c --out inline-c.exe --allow-trusted-c pkg::main
hue build examples/reflected_writer --out writer.exe
hue build examples/serialize_trait --out serialize.exe
hue run examples/text_views --out text-views.exe
hue run examples/inline_capacity --out inline-capacity.exe
hue run examples/owned_string --out owned-string.exe
hue run examples/static_hash --out static-hash.exe
hue run examples/hash_map --out hash-map.exe
hue run examples/inline_string/capacity.hue --out inline-text.exe
hue run examples/hash_map/owners.hue --out map-owners.exe
hue run examples/hash_map/custom_allocator.hue --out map-slots.exe
hue run examples/hash_map/inline_records.hue --out catalog.exe
hue run examples/owning_records --out owning-records.exe
cargo run -- query examples/reflected_writer pkg::main::encode_command
cargo run -- check std/src/lib.hue
cargo run -- doc std/src/lib.hue --test
cargo run -- doc std/src/lib.hue --json
cargo run -- verify examples/valid/std_guards.hue --json
cargo run -- lint examples/verified_game --json
hue build examples/verified_game --out verified-game.exe
cargo run -- verify examples/engine_scene --assume-allocation-success
cargo run -- symbols examples/engine_scene --json --assume-allocation-success
cargo run -- lex main.hue
cargo run -- parse main.hue
cargo run -- expand examples/valid/pattern_macros.hue --json --timings --repeat 2
cargo run -- ir main.hue
cargo run -- ir main.hue --dot
cargo run -- verify main.hue
cargo run -- verify examples/valid/callee_first.hue --json
cargo run -- verify examples/valid/inferred_contracts.hue --json
cargo run -- verify examples/valid/checked_lookup.hue
cargo run -- check main.hue --json --timings
cargo run -- check main.hue --repeat 3 --timings
cargo run -- verify examples/assumed-allocation/allocation_effects.hue --assume-allocation-success
cargo run -- check examples/assumed-allocation/heap_aliasing.hue --assume-allocation-success
cargo test
cargo bench --bench frontend
```

For a project, pass its entry file or the directory containing `main.hue` or `src/main.hue`. The Memory Checker rejects violations and unproven operations. Use a guard to prove a fact on one branch, `req` to pass facts from callers, and `inv` to pass facts between loop iterations. Write reusable predicates with `contract` and request proof at a program point with `#assert[predicate];`. See the [checked lookup example](examples/valid/checked_lookup.hue). `--assume-allocation-success` enables frontend heap examples under a stated assumption.

`build` checks the selected package and its dependencies, then emits the verified native code reached from the executable entry or the library's native exports. On Windows x64, use the packaged `hue.exe`. On a 64-bit Unix host, Hue uses the installed C toolchain and accepts `--cc` or `HUE_CC` overrides. `--release` enables backend optimization and strips Windows and Linux executables. Both profiles require the same proofs. `hue size` reports file bytes and compares builds. [Build model, link maps and debug artifacts](docs/NATIVE_BUILD.md)

On x86-64 Windows and Linux, ordinary builds default to Cranelift. Windows pure Hue builds use bundled LLD without launching Clang. Select `--backend c` for C emission. Use [`hue bundle`](docs/APE.md) to build one native command-line `.com` for both systems. The first portable build asks before installing its optional SDK. Ordinary builds do not need it. [Direct native benchmark](benchmarks/CRANELIFT.md)

Import C sources and headers with `use C`, call linked symbols with `trusted ffi fn`, or embed C with `trusted C`. Use `ffi export fn` to publish verified Hue code under a native symbol. A leading `export` separately controls visibility to dependent Hue packages. Hue checks the caller's obligations and exposes guarantees that depend on foreign code. [Native interoperability](docs/FFI.md) · [C callback and Hue export](examples/ffi_round_trip/) · [Windows DLL](examples/ffi_windows/)

Import scalar callback types directly from headers and use C-owned handles under a checked acquire, use and close protocol. [Callback and handle example](examples/c_callbacks_handles/main.hue)

Import named opaque pointers from C headers. Use them in checked multi-handle calls without a `void *` shim. [Named handle example](examples/c_opaque_handles/main.hue)

Build binary asset pipelines with hosted `std::fs`, verified byte and bit operations, and bounded compression. The portable Windows toolchain includes the codec sources and runnable examples. [Asset I/O guide](docs/ASSET_IO.md) · [Packed animation](examples/packed_animation/main.hue)

Verification checks callees first. A caller can use supported verified postconditions after it proves the callee's preconditions. Concrete trait methods use the same checking pipeline. The frontend evaluates scalar and optional compile-time calls and blocks, expands declarative expressions, and supports bounded record attributes. The [reflected writer example](examples/reflected_writer/main.hue) combines a generated allocation-free writer, inferred write effects, ghost proofs, and a recoverable buffer error.

- [Language specification](docs/SPEC.md)
- [Source documentation and checked examples](docs/HUEDOC.md)
- [Frontend milestones and research](docs/FRONTEND_MILESTONES.md)
- [Metaprogramming specification](docs/METAPROGRAMMING.md)
- [Inferred memory effects](docs/WRITE_FRAMES.md)
- [Access authority and migration](docs/PERMISSIONS.md)
- [Verified iteration bounds](docs/RESOURCE_BOUNDS.md)
- [Frontend architecture](docs/ARCHITECTURE.md)
- [Standard library and allocator design](docs/STANDARD_LIBRARY.md)
- [Iterators](docs/SPEC.md#iteration) and [hosted threads and parallel batches](docs/SCOPED_THREADS.md)
- [Native async tasks and timer contracts](docs/ASYNC.md)
- [Feature roadmap](docs/ROADMAP.md)
- [Representative benchmark results](benchmarks/RESULTS.md)
- [Generated-project benchmarks](docs/BENCHMARKS.md)

[Memory model](docs/MEMORY_MODEL.md) · [Verification and evidence](docs/VERIFICATION.md) · [Benchmark results](benchmarks/RESULTS.md)

## Project history and license

See [development history](docs/HISTORY.md) for the recovered checkpoints and gaps between them. Hue is licensed under [Apache 2.0](LICENSE). Bundled third-party code retains its own licenses and notices.
