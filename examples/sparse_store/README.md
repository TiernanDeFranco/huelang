# Sparse component storage

Build from the checkout with matching std sources.

```sh
hue verify examples/sparse_store --audit --deny-trust --deny-unchecked
hue build examples/sparse_store --backend cranelift --release
hue ir examples/sparse_store --cranelift --release
```

[`Store<T>`](model.hue) holds four keys, four generic components and
eight sparse entries inline. The two dense columns start empty. Only
the sparse entries need an initial value. Each holds a zero-based row,
or 4 for an empty slot. The initialized prefixes and equal dense lengths
are type invariants. Storage is package-visible for this example.

[`insert`](ops.hue) rejects out-of-range slots, occupied slots and a
full store. A successful insert proves both increments and the new
inverse entry. The caller issues generations. Use a fresh generation
after removing a key, and retire a slot before its generation wraps.

[`lookup`](../../std/src/collections/sparse.hue) reads at most one
sparse entry and one dense key. Before reporting a match, it validates
the slot bound, candidate bound, slot identity and generation.
A [present result](../../docs/CONTRACTS.md#successful-lookups) lets
`read` index the matching component without a second bounds guard.
The `#assert` statements check the two directions at compile time.

`remove` validates the moved slot before any mutation and calls
`remove_at`. Call the latter directly with a proven dense index, two
in-range slots and distinct slots if moving. It calls `swap_remove` on
both live columns. Both shrink by one. The contracts describe the
returned value, the cleared slot, the replacement key and component,
and the repaired inverse entry. [Entry key fields](../../docs/CONTRACTS.md#entry-fields-as-slot-indices)
restrict sparse writes to the original two slots.

The [caller](main.hue) removes slot 1, moves slot 5 into its row and
reuses slot 1 with generation 8. Reads and removal using generation 7
must fail. This covers one sequential store. An arbitrary missing or
corrupt mapping can hide a live key. These contracts do not establish
global uniqueness, completeness, generation issuance or concurrent use.

Run `cargo test --locked --test lookup_witness --test entry_fields --test inline_prefix_cache
--test std_stress`. Include ignored tests with a native toolchain for
the [stress matrix](../../docs/STANDARD_LIBRARY.md#fast-paths-and-their-tests).
The runner substitutes [a second driver](../../tests/fixtures/std_stress_sparse_store.hue)
for `main.hue` with the same two modules. It checks every four-step
schedule of removals and reinsertions over four logical keys. A private
copy clears the final repaired entry and must exit 22.
The [survival driver](../../tests/fixtures/std_stress_sparse_survival.hue)
proves that a previously found, separate row and its inverse entry survive
`remove_at`. It also reads every original key after each trial. Hiding a
different live key on the final trial must produce exit 23.
