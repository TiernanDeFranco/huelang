# ADT storage experiment

Naturally aligned fixed-stride storage is the baseline for ordinary Hue enum values. Boxing just the rare large payload reduced retained heap bytes by 3.9–7.2× and made these scans and random reads faster. It also needed thousands of allocations. An aligned sequential stream or an indexed arena reduced retained bytes further and cut allocation counts. This experiment supports keeping representation choices explicit. It gives no reason to add a general-purpose `PackedList<T>` to the language.

## Four layouts

| Layout | Addressing | Storage and mutation |
| --- | --- | --- |
| Fixed | One constant-stride array | One naturally aligned slot per value. An entire slot can change variant in place. A payload reference needs proof that its supporting variant remains live and unchanged. |
| Indirect | One constant-stride array, plus one pointer load for a rare variant | Common payloads stay inline. Large payloads own separate blocks. Changing variant may allocate or free. This models selectively using Hue `@`. |
| Sequential | Advance by the tagged record's active size | One aligned stream, with an eight-byte tag slot before each payload. Same-variant edits can be in place. A size-changing replacement can move later records. No random access in the experiment. |
| Indexed | Look up the tag and offset, then access the typed child | One type byte and one 32-bit offset per value plus naturally aligned per-variant arrays. Same-variant edits can be in place. Changing variant would need insertion or removal in the child storage and any associated proof of address stability. |

Goose exposes fixed and variable-sized enums at the use site. Its variable layout keeps active payloads adjacent and gives up direct indexing and variant-changing assignment. Goose uses its own reference rules and layout, so its timings and byte sizes are outside this comparison. [Goose enum tutorial](https://aardappel.github.io/goose/docs/tutorial.html#9-enums-in-two-sizes)

Arrow dense unions separate type IDs and 32-bit offsets from typed child arrays. They support constant-time lookup with five bytes of metadata per element. The benchmark uses the same metadata widths and aligned child arrays. Its in-process mutations and ownership are outside Arrow's interchange rules. [Arrow dense union](https://arrow.apache.org/docs/format/Columnar.html#dense-union)

## Reproduce

```powershell
New-Item -ItemType Directory -Force target/tmp/adt-layout-study | Out-Null
rustc --edition=2024 -C opt-level=3 benchmarks/adt_layout.rs -o target/tmp/adt-layout-study/adt_layout.exe
target/tmp/adt-layout-study/adt_layout.exe 131072 17
rustc --edition=2024 -C opt-level=3 -C symbol-mangling-version=v0 --emit=asm benchmarks/adt_layout.rs -o target/tmp/adt-layout-study/adt_layout.s
```

Windows x64, Intel i9-9900K, Rust 1.97.1. Three fresh builds and process runs on the same host, with ordinary OS caches. Each row reports the median of the three run medians after one untimed warm-up and 17 timed samples per operation. A deterministic seed generates 131,072 values per workload and supplies a random permutation. Each layout is built from the same fixture. Full-data digests check tags and every payload word in order before and after mutation. Timed operations use the same selected field reads and first-field updates. The random operations visit each slot exactly once per pass.

These synthetic workloads model payload size and skew in render commands, replay events, AST nodes and asset records. They do not render frames, replay a game, parse an AST, or load assets. Requested heap bytes count owned buffers at measured capacity, including boxed payload blocks. Allocation counts are the number of those blocks reserved or boxed by construction. They exclude allocator headers, stack descriptors, the input fixture and the random access permutation. Construction times are single samples per process and include only materialization from the generated fixture.

| Workload | Unit count | Common count × bytes | Rare count × bytes | Full-data digest |
| --- | ---: | ---: | ---: | --- |
| Render | 10,335 | 116,859 × 32 | 3,878 × 192 | `789c212244bded41` |
| Replay | 15,624 | 112,807 × 24 | 2,641 × 128 | `64cdc76dcea06e15` |
| AST | 19,533 | 104,981 × 16 | 6,558 × 256 | `4e302ba89ea71f92` |
| Registry | 3,983 | 115,369 × 40 | 11,720 × 384 | `71825e784458fae8` |

## Results

Read and edit columns are nanoseconds per logical slot. A dash denotes an unsupported operation or variable stride.

| Workload | Layout | Stride B | Heap MiB | Allocations | Build layout ms | Scan | Random read | Sequential edit | Random edit |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Render | Fixed | 200 | 25.00 | 1 | 3.52 | 4.85 | 10.98 | 3.44 | 7.43 |
| | Indirect | 40 | 5.71 | 3,879 | 2.06 | 1.64 | 3.72 | 1.63 | 2.96 |
| | Sequential | — | 5.28 | 1 | 1.77 | 1.89 | — | 1.72 | — |
| | Indexed | — | 4.90 | 4 | 2.02 | 3.78 | 7.79 | 2.84 | 5.77 |
| Replay | Fixed | 136 | 17.00 | 1 | 2.41 | 4.58 | 12.56 | 3.21 | 8.63 |
| | Indirect | 32 | 4.32 | 2,642 | 1.44 | 1.74 | 3.78 | 1.71 | 3.13 |
| | Sequential | — | 3.90 | 1 | 1.19 | 1.88 | — | 1.80 | — |
| | Indexed | — | 3.53 | 4 | 1.22 | 3.96 | 8.09 | 3.23 | 5.92 |
| AST | Fixed | 264 | 33.00 | 1 | 4.65 | 6.00 | 11.60 | 4.20 | 10.47 |
| | Indirect | 24 | 4.60 | 6,559 | 1.91 | 2.06 | 4.52 | 2.24 | 3.78 |
| | Sequential | — | 4.20 | 1 | 1.81 | 2.40 | — | 2.19 | — |
| | Indexed | — | 3.83 | 4 | 2.08 | 4.39 | 7.81 | 3.50 | 6.22 |
| Registry | Fixed | 392 | 49.00 | 1 | 6.96 | 7.91 | 11.91 | 4.64 | 8.66 |
| | Indirect | 48 | 10.29 | 11,721 | 3.81 | 2.04 | 5.30 | 1.91 | 4.13 |
| | Sequential | — | 9.69 | 1 | 2.81 | 2.34 | — | 2.41 | — |
| | Indexed | — | 9.32 | 4 | 3.37 | 3.95 | 9.76 | 3.09 | 7.05 |

The fixed AST slot is 264 bytes, versus 24 for the common case with its tag and alignment. Only 5% of the AST values need the 256-byte payload. This is the sort of skew where a stride diagnostic could report exact bytes and suggest moving the large payload behind `@` or keeping it in an indexed arena. The compiler can know the static stride. The workload supplies the observed frequency.

Fresh optimized host builds took 2.861–2.893 s with a 2.877 s median. The generated x64 scan bodies contained 30–32 static instructions for fixed storage, 31–32 for indirect storage, 50 for sequential storage, and 60 for indexed storage. Counts came from the specialized `scan` assembly functions, including their cold branches. They are static instruction counts, not dynamic instruction counts or machine-code byte sizes. This experiment measures Rust code generation and build time. Hue's verifier, C backend, and Cranelift backend were outside the experiment.

## Native Hue smoke measurement

Built and ran [the Hue ADT example](../examples/adt/) three times on each Windows x64 backend. Each build used a freshly named executable, `--release --clean`, and the debug Hue CLI with the bundled native tools. The times include the frontend, verification, native generation, and linking. They exclude running the executable. All six runs exited successfully.

| Backend | Clean build samples | Median | Executable |
| --- | --- | ---: | ---: |
| C | 3,882.2 ms, 619.9 ms, 879.4 ms | 879.4 ms | 54,784 bytes |
| Cranelift | 521.9 ms, 431.8 ms, 656.3 ms | 521.9 ms | 56,320 bytes |

These small-program build times used ordinary OS caches. The first C run was an outlier. The executable size includes platform startup and runtime code. The table measures Hue's fixed-stride implementation and does not compare unimplemented Hue storage modes.

## Implications for Hue

- Keep the ordinary value and array stride stable. The indexed layout saved 9–18% of requested bytes beyond selective indirection with four buffers, at a cost in random-read latency. Reserve those buffers in an arena where bulk construction and shared lifetimes fit. A contiguous variable-sized stream suits traversal when its elements stay the same size.
- A compiler may erase a tag in a register after proving the active variant. It must preserve the declared memory layout wherever size, alignment, address, ABI, or aliasing is observable. Introducing allocation would also change the effect guarantees. A niche is a candidate only when an unused payload encoding is provable and the boundary permits that chosen representation.
- Variant typestate and resource cleanup solve different problems. Consuming a recording handle to yield a finished handle can enforce the order of explicit calls. Affine ownership still permits dropping the recording handle. Resource-specific cleanup can cancel it deterministically. Requiring every recording to finish would add a separate must-complete property through all control-flow exits. That policy need not be part of enum layout or matching.
