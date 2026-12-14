# Native iteration and worker pools

## Particle scheduling

The C harness runs the same position/velocity update with a direct loop and with the native scheduler shipped by `std::parallel`. The caller counts as one participant. Each median uses nine samples after a warm-up, with allocation and initialization outside the timing. Every sample checks all three updated position components of every particle. The harness also checks nested submissions to the same and a different pool. [Benchmark source](parallel_pool.c)

Win64 on an Intel Core i9-9900K, bundled Clang with `-O3`. Times are microseconds per batch. The parallel rows force dispatch to expose scheduling costs.

| Particles | Direct | 2 participants | 4 participants | 8 participants | 16 participants |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 65,536 | 61.6 | 33.5 | 24.3 | 44.3 | 56.6 |
| 262,144 | 249.9 | 130.4 | 73.5 | 61.6 | 66.4 |
| 1,048,576 | 1,607.5 | 923.4 | 750.6 | 790.3 | 932.9 |

At 262,144 particles, eight participants were 4.06× faster than the direct loop. At 1,048,576 particles, four participants were fastest. Forced two-particle batches took about 0.15 µs with two participants and 8.23 µs with sixteen. The default is 32,768 items through four participants on Windows, rising with the participant count. A caller can supply a different threshold for its kernel.

The POSIX build was compiled with Zig targeting GNU/Linux at `-O2` and run in Ubuntu WSL. At 262,144 particles, the same columns measured 269.0, 164.4, 132.8, 183.8, and 226.5 µs. POSIX uses a more conservative default of 32,768 items per participant based on the measured WSL dispatch cost.

Instrumenting the pool's C allocator calls on POSIX counted one allocation at open, zero across 500 submitted batches, and one release at close. This count covers calls made by the pool. Host thread internals manage their own resources.

## Native Hue iteration

A second harness invokes the same Hue particle update with a counted range or a `Range.take` cursor. These matched Win64 release medians use seven runtime samples per path. Every variant returned the checksum 439635.27472830273. [Reproduction tool](../tools/src/bin/hue-bench-iterators.rs): `cargo run --manifest-path tools/Cargo.toml --bin hue-bench-iterators -- PATH_TO_HUE`.

| Backend | Counted range | Cursor before wrapper elision | Cursor with wrapper elision | Cursor code bytes saved |
| --- | ---: | ---: | ---: | ---: |
| Cranelift | 18.1 ns/particle | 187.0 ns/particle | 138.1 ns/particle | 192 |
| C | 6.6 ns/particle | 35.4 ns/particle | 29.3 ns/particle | 48 |

Cursor code shrank within the existing PE section padding, so total executable size stayed at 34,816 bytes on both backends. The counted path stayed faster. An unused iterator import produced byte-identical executables on both backends.

## Native builds and output size

Five Win64 builds per setting using the development compiler to emit release executables. The warm build reuses saved Memory Checker proofs and uses the ordinary native build path. These builds still emit and link the native program. [Reproduction script](../tools/src/bin/hue-bench-parallel-build.rs)

| Program | Cranelift clean / warm | C clean / warm | Cranelift bytes | C bytes |
| --- | ---: | ---: | ---: | ---: |
| Minimal entry | 48 / 49 ms | 131 / 124 ms | 9,216 | 9,216 |
| Unused pool and thread imports | 110 / 128 ms | 189 / 202 ms | 9,216 | 9,216 |
| Pool map, zip, filter and reduce | 451 / 479 ms | 479 / 487 ms | 15,360 | 14,848 |
| Disjoint particle updates | 462 / 477 ms | 479 / 491 ms | 13,824 | 13,312 |
| Standalone thread | 421 / 436 ms | 450 / 465 ms | 10,240 | 9,728 |
| Worker channel | 432 / 453 ms | 460 / 475 ms | 11,264 | 11,264 |

The unused imports emitted zero foreign C units. Matched images differed only in the PE timestamp when the builds crossed a timestamp boundary. Native pool examples compiled two foreign C units each. A separate probe with the opt-in C-object cache took about 6.9 s per hosted example in this development compiler. Preprocessing and toolchain fingerprinting outweighed C-object reuse for these small sources. [Native C cache behavior](../docs/NATIVE_BUILD.md#foreign-c-object-cache)
