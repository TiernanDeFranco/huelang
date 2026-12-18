<img src="docs/hue-logo.svg" width="340" alt="Hue">

Hue is a systems language built around a memory checker. It checks how you use memory: whether an index is in bounds, whether the data has been initialized, and whether the storage is still alive. When a function proves a memory fact in its contract, its caller can use that fact.

I started Hue because I was frustrated with slow Rust builds and build folders that kept growing. I wanted much faster iteration without giving up memory safety or the runtime performance I was used to.

That line of thinking led me to a memory checker while I was looking over the glue code my game engine generates at build time. Some of it was marked `unsafe`, but I knew why it was safe: the engine only calls that function with the game state of the script it was generated for. I wanted to be able to prove that the function couldn't be called outside that context and have the compiler check my proof.

Hue starts with the facts it can infer from ordinary code. If it needs more, you can give it a guard, a contract, or an assertion. The checker verifies those facts rather than taking your word for them. Callers have to establish a function's requirements, and if Hue can't prove an operation is safe, it rejects it in safe code.

Hue is designed for fast iteration with AI coding tools while keeping memory safety checks in the compiler.

## Hue syntax

```hue
fn next_slot(index: usize) -> usize
    req: [index < 3]
    ens: [result < 4]
{
    index + 1
}

fn main() -> i32 {
    let scores = [11, 22, 33, 42];
    let slot = next_slot(2);
    #assert[slot < 4];
    if scores[slot] == 42 { 0 } else { 1 }
}
```

`req` is what the caller has to prove. `ens` is what the function proves about its result. Here Hue uses the return bound to check the array access. The `#assert` asks the checker to show that fact explicitly; it doesn't add a runtime check. Arrays use `[T; N]`, borrowed slices use `&[T]` and `&mut [T]`, and heap allocation is explicit with `@`. See the [complete example](examples/ape_cli/main.hue) and [contracts reference](docs/CONTRACTS.md).

## First-class portable bundles

Run `hue bundle` in an executable project to produce one native `.com` that runs on x86-64 Windows and Linux. It isn't a ZIP of separate builds, and the recipient doesn't need Hue installed.

```toml
[build]
target = "ape"
```

Set this in `hue.toml` to make the portable executable the output of ordinary `hue build` and have `hue check` use the same ABI. You can select platform-specific implementations in Hue without shipping separate files. Bundle builds use the optional Cosmopolitan SDK (via WSL on Windows). [Build and run a bundle](docs/APE.md) · [Choose a host implementation](examples/bundle_hosts/).

## First-class embedded builds

Select the embedded preset and a supported target in the same project manifest:

```toml
[build]
preset = "embedded"
target = "x86_64-qemu"
```

`hue build` emits a freestanding firmware image for that target. The preset disables hosted capabilities and forbids heap allocation in reached code, including dependencies. The [bootable example](examples/firmware_qemu/) uses four bytes of caller-provided scratch storage instead. `hue build --json` reports the linked RAM footprint and reserved machine stack, not peak stack usage.

A workspace can build a normal desktop executable and a separate firmware image with `hue build --all`. The documented firmware target is x86-64 QEMU Multiboot, not a promise that an arbitrary board or Arm chip is supported. [Firmware toolchain and target limits](docs/NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu) · [Workspace manifests](docs/PACKAGES.md).

## What Hue checks

Say you're copying scores into an array with room for four. You ask `copy_prefix` to fill only the first two slots. After the call, the array looks like this:

| Index | 0 | 1 | 2 | 3 |
| --- | --- | --- | --- | --- |
| Value | 11 | 22 | unwritten | unwritten |

```hue
fn main() -> i32 {
    let src = [11, 22, 33, 44];
    let mut dst: [i32; 4];

    let written = copy_prefix(&src, dst[0..2]);
    let ready: &[i32] = dst[0..written];

    if ready[0] == 11 && ready[1] == 22 { return 0; }
    1
}
```

`dst[0..2]` means slots 0 and 1. The helper returns how many slots it wrote, and its contract gives Hue a fact it can check: those slots now hold readable values. `ready` gives you access to just those slots without copying them again.

Try adding `let third = dst[2];` after the copy. Hue refuses to compile it. Slot 2 exists, but nobody has written a value there. A bounds check alone wouldn't catch that. [See the helper and its contract](examples/memory_relationships/copy_prefix.hue).

[See how to import reusable proofs from the standard library](examples/std_proofs/).

The same idea applies to references. Two writable references can point at the same value if the compiler can prove the actual accesses are safe. Heap allocation is explicit with `@`. Ordinary scope cleanup is automatic, and fixed arrays and stack scratch space do not need a heap allocation. See the [memory model](docs/MEMORY_MODEL.md) and [contracts](docs/CONTRACTS.md) for what the checker can prove today.

## Try it

From a checkout, with a Rust toolchain that supports the 2024 edition:

```sh
cargo run -- check examples/memory_relationships/copy_prefix.hue
cargo run -- run examples/project_hello
```

The first command checks the prefix example. The second builds and runs a small Hue project that exits successfully if its assertion passes. On Windows x64, see the [portable toolchain instructions](docs/PORTABLE_WINDOWS.md) if you’d rather run `hue.exe` directly.

Try the text and map examples with `hue` on your path.

```sh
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
```

## Where to go next

- [Native builds](docs/NATIVE_BUILD.md) and [benchmarks](benchmarks/RESULTS.md): see what you can build today and how compile times were measured.
- [C interop](docs/FFI.md) and [portable executables](docs/APE.md): call C code or bundle a supported command-line program for x86-64 Windows and Linux.
- [Packages](docs/PACKAGES.md) and [editor setup](editors/hue/README.md): start a project or add syntax highlighting.
- [Language spec](docs/SPEC.md), [examples](examples/), and [roadmap](docs/ROADMAP.md): Hue is still early, and syntax and target support can change.

The compiler is written in Rust in `crates/huec/src/`. The optional [Rust developer tools](tools/README.md) have their own Cargo package and are separate from the compiler build. To list the tools:

```sh
cargo run --manifest-path tools/Cargo.toml --bin hue-tools
```

The standard library is written in Hue in `std/src/`. Run `cargo test` if you are working on the compiler.

Hue is licensed under [Apache 2.0](LICENSE). Bundled third-party code retains its own licenses and notices. See the [development history](docs/HISTORY.md) for recovered checkpoints.
