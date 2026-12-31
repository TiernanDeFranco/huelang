# Freestanding evidence

Hue treats freestanding support as a capability boundary. Core source can use
portable `std` modules that do not allocate or call an operating system. A
reachable filesystem, dynamic-loader, thread, parallel, or OS service call is
rejected with a target diagnostic. Unused hosted modules do not add native
dependencies to a freestanding output.

## Reproducible checks

The core-only example is [`examples/core_freestanding`](../examples/core_freestanding/).
Run this from the repository root:

```text
hue check examples/core_freestanding --json
hue build examples/core_freestanding --out core.bin --json
cargo test --test target_capabilities
```

The positive path checks portable array, option, string, and scalar helpers.
Generic `std::array::len` and `last_index` replace the old `i32`-specific
variants; the latter proves the exact last index and rejects empty input.
Core `std::time::Duration` remains freestanding, while application imports
of `std::time::clock` and `std::os` require a hosted target. Development
standard-library discovery does not make unrelated hosted helpers reachable.
The target-capability tests also check a real dependency package where a
reachable `std::fs` call fails with `HUE-PKG004`, while a dead filesystem branch
does not select the filesystem C source. A hosted check of the same source is a
separate test and must pass.

## Sparse generation boundary program

On Windows x64 the [generation driver](../tests/fixtures/std_stress_generations.hue)
also linked as a 348-byte x86_64-qemu image. To reproduce, copy the
`core_freestanding` manifest into a fresh directory, put the driver at
`src/main.hue` with `#[target(freestanding)]` on a new first line and run
`hue build DIR --clean --out generations.bin` with the matching portable
compiler. The source directive selects the freestanding environment.
Selecting the firmware recipe alone on the hosted source fails with
`HUE-N003`. This was a link test only. QEMU was unavailable.

The [stored counter driver](../tests/fixtures/std_stress_advance.hue)
linked at 736 bytes using the same recipe on Windows x64. It uses an
offset window and a single-slot exhaustion case. QEMU was unavailable,
so execution evidence for these cases is limited to hosted Windows.

For the [replay proof](../tests/fixtures/sparse_replay.hue), use the same
recipe and replace its empty entry point with this caller.

```hue
fn main() -> i32 {
    let mut g: [u32; 3] = [5, 7, 9];
    if !observe(g[0..3], 1, 7) { return 1; }
    if g[1] != 8 || g[0] != 5 || g[2] != 9 { return 2; }
    0
}
```

Windows x64 linked byte-identical 348-byte x86_64-qemu images with and
without the four assertions inside `observe`. No QEMU execution.

## Current boundary

The implemented freestanding target is the C firmware recipe
`x86_64-qemu` (`x86_64-unknown-none-elf`). The checker and C emitter are
available without QEMU. On Win64 the bundled Clang and LLD linked a
407-byte image, with 16,384 resident non-stack bytes and a 65,536-byte
stack reservation. All 11 firmware and 9 capability tests passed. QEMU was
unavailable on PATH, so boot and runtime stack use remain untested. The current
portable source capability gate covers `std::fs`, `std::dylib`,
`std::thread`, `std::parallel`, compression backends, and `std::os` path
resolution. Other foreign code remains a trusted boundary and is reported by
the ordinary verification audit. No unsupported service is replaced by a
runtime no-op.
