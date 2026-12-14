# Heterogeneous storage measurements

This Rust experiment compares five representations for a trait method whose two implementations read different concrete layouts. Each run inserts 100,000 values with reserved capacity, walks them 24 times in insertion order, and removes them from the tail.

- **Generic** specializes the same trait operation for a contiguous `Vec<T>` of Circles.
- **Enum** uses a contiguous `Vec<ShapeValue>` with one tag and room for the largest payload at each position.
- **Boxed** uses `Vec<Box<dyn Shape>>` with one allocation per payload.
- **Grouped** uses aligned concrete vectors plus a four-byte tagged insertion-order entry per value. The tag selects one of two concrete calls.
- **Borrowed** uses the concrete backing vectors and a contiguous `Vec<&dyn Shape>` of two-word descriptors. Its tail removal only releases the descriptor.

Circle uses a four-byte size and alignment. Rectangle uses a 32-byte size and eight-byte alignment. The homogeneous workload contains only Circles. The predictable and randomized workloads have the same 71,430 Circles and 28,570 Rectangles. A fixed-seed shuffle of the type sequence produces the randomized workload. Generating the sequence is outside the timed insertion phase. Each executable's ordered checksum is checked by a independent Rust reference. The grouped benchmark also cross-checks sums computed in insertion order and by type.

## Windows results

Measured on Windows 10 Pro x64, Intel Core i9-9900K at 3.60 GHz, 16 logical processors and 64 GiB RAM. Rust 1.97.1 used `-C opt-level=2`. Each design discarded one build/run warmup and kept 11 samples. Fresh rustc/linker processes use ordinary host caches. Times are median / p95 milliseconds. Each walk processes 2.4 million values.

| Workload | Design | Allocations | Peak requested bytes | RSS p95 MiB | Insert ms | Ordered walk ms | Tail remove ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Homogeneous | Generic | 1 | 400,000 | 4.17 | 0.185 / 0.208 | 2.305 / 2.901 | 0.027 / 0.035 |
| Homogeneous | Enum | 1 | 4,000,000 | 7.30 | 0.686 / 0.878 | 3.394 / 4.741 | 0.114 / 0.170 |
| Homogeneous | Boxed | 100,001 | 2,000,000 | 6.60 | 5.169 / 11.323 | 3.848 / 5.050 | 2.721 / 3.009 |
| Homogeneous | Grouped | 2 | 800,000 | 4.48 | 0.350 / 0.372 | 2.333 / 2.713 | 0.131 / 0.196 |
| Homogeneous | Borrowed | 2 | 2,000,000 | 5.39 | 0.480 / 0.593 | 3.479 / 3.744 | 0.039 / 0.044 |
| Predictable | Enum | 1 | 4,000,000 | 7.30 | 0.698 / 0.801 | 3.773 / 6.308 | 0.114 / 0.195 |
| Predictable | Boxed | 100,001 | 2,799,960 | 7.52 | 5.384 / 6.848 | 4.334 / 5.029 | 2.839 / 3.286 |
| Predictable | Grouped | 3 | 1,599,960 | 5.07 | 0.537 / 0.869 | 2.905 / 3.032 | 0.148 / 0.255 |
| Predictable | Borrowed | 3 | 2,799,960 | 6.16 | 0.676 / 0.834 | 3.503 / 3.717 | 0.038 / 0.043 |
| Randomized | Enum | 1 | 4,000,000 | 7.30 | 0.671 / 0.897 | 8.268 / 8.505 | 0.114 / 0.152 |
| Randomized | Boxed | 100,001 | 2,799,960 | 7.52 | 5.500 / 6.531 | 9.063 / 9.938 | 2.889 / 3.111 |
| Randomized | Grouped | 3 | 1,599,960 | 5.03 | 0.926 / 0.998 | 8.053 / 8.969 | 0.363 / 0.368 |
| Randomized | Borrowed | 3 | 2,799,960 | 6.18 | 0.977 / 1.268 | 8.147 / 8.724 | 0.039 / 0.052 |

Allocation counts and peak requested bytes cover insertion. The global allocator probe adds atomic accounting to insert/remove and excludes startup allocations, the workload sequence, and allocator metadata. RSS includes runtime startup. The current runner reads the native peak working set on Windows, or GNU time maximum RSS when available on Linux. The historical results below sampled the working set during the run and can miss short-lived peaks. Tail removal excludes whole-container release and interior compaction.

| Design | Clean compile + link ms | Compiler RSS p95 MiB | Executable bytes |
| --- | ---: | ---: | ---: |
| Generic | 484.77 / 557.63 | 125.1 | 171,520 |
| Enum | 474.51 / 517.24 | 125.2 | 170,496 |
| Boxed | 506.15 / 554.25 | 125.6 | 172,032 |
| Grouped | 555.19 / 579.70 | 125.4 | 175,616 |
| Borrowed | 504.01 / 557.48 | 124.9 | 172,032 |

| Grouped workload | Ordered sum ms | Explicit batch sum ms |
| --- | ---: | ---: |
| Homogeneous | 2.877 / 3.796 | 2.295 / 3.568 |
| Predictable | 3.212 / 3.659 | 2.371 / 3.053 |
| Randomized | 7.762 / 7.905 | 2.355 / 2.500 |

Grouped storage requested 43% fewer bytes than boxed storage in either mixed workload. Grouped and enum traversal had close medians on randomized input, while the enum inserted and removed faster there. One contiguous concrete vector used the least storage for homogeneous input. Explicit batches made the largest difference for the order-independent sum on randomized input. That reduction can legally visit each type separately. Insertion-order iteration keeps its original order.

These measurements support keeping concrete storage for homogeneous containers and evaluating grouping where few type groups share a large owning collection. The next representation decision needs dynamic growth, interior removal, relocation costs, more type layouts and hardware cache/branch counters. See the supported Hue storage and dispatch rules in [Trait collections](../docs/TRAIT_COLLECTIONS.md).

```powershell
cargo run --manifest-path tools/Cargo.toml --bin hue-bench-trait-representations -- --workload all --samples 11 --items 100000 --rounds 24
```

## Native forwarding evidence

The Windows x64 Cranelift release build of [trait_forwarding](../examples/trait_forwarding/main.hue) returned 0 before and after the forwarding optimization. The previous `known_named` body loaded the witness address into `rdx`, called `consumer::read`, and reached the selected implementation through `call *%r10` in the wrapper. The updated body passes the thin address and directly calls the captured adapter method. `known_direct` likewise calls its two argument helpers in source order, followed by the captured method. `default_score` directly calls the other adapter selected inside the consumer module. The indexed-descriptor path still reaches the indirect instruction.

The Cranelift object decreased from 1,873 to 1,687 bytes for this fixture. Both linked PE executables were 55,296 bytes. The C-generated object decreased from 2,701 to 2,380 bytes and the linked PE decreased from 55,296 to 54,784 bytes.

Fresh checks and builds used the same source and bundled linker. Each backend discarded one warmup and measured 11 alternating old/new builds. Each executable returned 0. Times are median / p95 milliseconds. Link time varied across the run and dominated the Cranelift wall time.

| Backend | Compiler | Verify ms | Hue IR optimize ms | Lower ms | Machine codegen or C compile ms | Link ms | Build wall ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cranelift | Before | 0.433 / 0.587 | 0.216 / 0.306 | 0.438 / 1.786 | 2.434 / 3.557 | 233.44 / 347.03 | 344.06 / 710.17 |
| Cranelift | After | 0.462 / 0.521 | 0.260 / 0.581 | 0.426 / 0.586 | 2.724 / 2.988 | 197.79 / 338.91 | 306.71 / 451.45 |
| C | Before | 0.244 / 0.360 | 0.127 / 0.185 | — | 76.90 / 87.97 | 76.36 / 87.55 | 161.42 / 181.80 |
| C | After | 0.260 / 0.406 | 0.141 / 0.214 | — | 74.85 / 85.66 | 74.11 / 83.85 | 159.45 / 182.98 |

```powershell
hue ir examples/trait_forwarding --cranelift --release
hue build examples/trait_forwarding --backend cranelift --release --out target/forwarding.exe --timings --json
objdump -d target/forwarding.exe
```
