# Generic sparse-set ECS workload (not Perro)

A standalone generational sparse set with 4,096 live entities, a dense capacity of 8,192 and 16,384 sparse slots. The C-compatible records store dense keys and scalar components separately, plus the inverse sparse row map and a live length. Lookup mirrors `std/src/collections/sparse.hue`: validate slot, live dense row, slot identity and generation. Insertion rejects occupied/out-of-range/full cases; removal validates the victim, then the moved tail and its inverse map before swap-removing and clearing the old sparse slot. The explicit moved-slot inequality guard is intentionally identical in all three implementations. Unlike the example's private generic type, all benchmark storage is pre-initialized and supplied across a reviewed FFI boundary. `INT32_MIN` is reserved for missing components in this fixture (input components are nonnegative). This is a separate ECS experiment, not the Perro node runtime.

Validation runs 8,192 mixed churn operations with exact dense ordering/sparse row match and an independent per-slot generation/value oracle, missing and stale keys, duplicate inserts, out-of-range slots, and a corrupt tail inverse refusal before timing. All candidates execute the same C driver, seven paired samples alternating C/candidate order, 128 frames/sample: 4,096 lookups (live/stale/missing/out-of-range mix) or 512 remove/reinsert/stale-lookup triples. Final whole live state and checksum must match. Rust uses checked indexing, no_std/panic=abort FFI shell. The Hue body is verified with no local trust or unchecked operations: find 10 states/7 checks, insert 7/13, remove 17/29. Caller's initialized/writable storage and C driver are the explicit foreign contracts.

Run `./benchmarks/systems/ecs_sparse/run-windows.ps1` from a built Windows x64 checkout. Rust GNU target required; `-Hue`, `-Clang`, and `-Output` may override defaults.

## Baseline, Windows i9-9900K, December 28

Median microseconds per frame (candidate / paired C):

| Backend | 4,096 lookups | 512 churn triples |
|---|---:|---:|
| Hue Cranelift | 11.852 / 9.214 | 6.529 / 4.473 |
| Hue generated C | 9.197 / 9.180 | 3.877 / 4.611 |
| Rust checked | 9.689 / 9.171 | 3.930 / 3.882 |

Exact checksums/state pass. Pair within executable rather than treating C as a universal baseline: code placement and compilation/link options affect timing. Cranelift IR unnecessarily materializes temporary Key records on stack, reloading just scalar fields; investigate eliminating those snapshots without lazy rereads or changed alias semantics. These are extracted operations, not a fully featured ECS library performance claim.

After general immutable scalar-field-only record snapshot replacement, five interleaved process comparisons / 35 paired samples per mode: lookup 11.833 -> 11.084us (paired C 9.145 / 9.802), churn 6.541 -> 6.277us (C 4.384 / 4.303). Normalized ratios improve 1.293 -> 1.132 and 1.492 -> 1.459. One unnecessary stack record eliminated in lookup and removal; whole-record moves/constructors remain unchanged. This is a modest general runtime improvement, not C superiority. Snapshot mutation and address-borrow regressions pass.

### Exact 16-byte record snapshots for whole-record stores

A second immutable-snapshot representation carries two full 64-bit words from the original binding to later direct whole-record stores; field projections extract the correctly typed bits. This is limited to ordinary immutable Copy records of exactly 16 bytes with scalar fields wholly within each word, one stable-place definition, and only direct scalar projection/whole assignment uses. The store-address analysis distinguishes an actual lvalue from read-only index/pointer expressions; borrowing the snapshot, passing or returning it, ownership, mutable locals and other unadmitted uses retain stack lowering. No field reads are delayed past source mutation; every copied byte including padding is preserved. Native sparse-set removal loses its 16-byte explicit stack slot. Five alternating process pairs per CPU (35 paired samples per workload/backend): baseline CPU churn 6.287 -> 6.141 us (2.3% less); native CPU 6.293 -> 6.138 us (2.5% less), normalized C-paired ratios 1.461 -> 1.427 and 1.455 -> 1.400. Lookup absolute timing is unchanged (~11.14 us); paired C lookup varies with binary placement, so do not infer a lookup improvement. Whole-state oracle passes on each run. Raw `target/perf-probes/packed-record-snapshot-paired/1798474086851212400/results.csv`. Dedicated mixed signed/float/padded record fixture passes both C and Cranelift in both profiles and CPU selections, covering source mutation, field as destination index, byte-exact padding and address-borrow fallback. This is a small useful ECS improvement, not C parity.
