# Sparse component storage

Build from the checkout with matching std sources.

```sh
hue verify examples/sparse_store --audit --deny-trust --deny-unchecked
hue build examples/sparse_store --backend cranelift --release
hue ir examples/sparse_store --cranelift --release
```

[`Store<T>`](model.hue) holds four keys, four generic components and
eight sparse entries with eight generation counters inline. The two
dense columns start empty. Each sparse entry holds a zero-based row
or 4 for an empty slot. Initialize the corresponding counter to zero.
Type invariants pair the two dense lengths and the two sparse lengths.

[`spawn(slot, value)`](issue.hue) returns the newly issued key or None.
It uses the store's own counter. Generation zero is valid. A successful
[`insert(key, value)`](ops.hue) sets the next allowed generation to
`u64(key.generation) + 1`. Direct insertion may skip generations but
cannot reissue a lower one. At 2^32 the slot is permanently exhausted.
Only successful inserts advance the counter. Full, out-of-range, occupied
and stale requests return false. Removal leaves history in place.

The [generic proof](../../tests/fixtures/sparse_history.hue) preserves an
arbitrary counter across removal and any other counter across direct
insertion. The [issuance test](../../tests/fixtures/std_stress_sparse_issue.hue)
exercises all eight slots through exhaustion. Run `cargo test --locked
--test inline_prefix_cache sparse_` for stale cache and mutation tests.

The [reuse driver](../../tests/fixtures/std_stress_sparse_store.hue)
compares issued keys with an independent u32 array and
`advance_generation` across 256 schedules. The [caller proof](../../tests/fixtures/sparse_replay.hue)
proves replay refusal on that array. Run `python -B
benchmarks/systems/sparse_refusal.py HUE replay` on Windows to compare
code with and without the three replay assertions.

History belongs to this store. The fields are package-visible for
in-place construction and test fault injection. A package writer can
still defeat the API by resetting the counters. Never reuse a handle
with a different store, even if slot and generation match. Serialize
access. There is no atomicity or global identity guarantee.

For a [different-slot insert](../../tests/fixtures/sparse_insert_generic.hue),
the original inverse, key and component survive success and rejection.
The public length guarantees keep the old row readable. The verifier
checks each indexed store against the original lengths or requested
slot. No runtime witness is passed to `insert`. Run `cargo test --locked
--test inline_prefix_cache insertion_` and `python -B
benchmarks/systems/sparse_refusal.py HUE insert-grid` with a Windows
release compiler for the four-layout model.

For a [same-slot insert](../../tests/fixtures/sparse_occupied_generic.hue),
a live inverse proves refusal for every generation. The [combined proof](../../tests/fixtures/sparse_any_insert_generic.hue)
covers any request. Run `cargo test --locked --test inline_prefix_cache
occupied_public` and use `occupied-grid` for 120 native attempts using the
current, next and previous generations. A vacant slot alone cannot prove
that insertion succeeds.

[`lookup`](../../std/src/collections/sparse.hue) reads at most one
sparse entry and one dense key. Before reporting a match, it validates
the slot bound, candidate bound, slot identity and generation.
A [present result](../../docs/CONTRACTS.md#successful-lookups) lets
`read` index the matching component without a second bounds guard.
The `#assert` statements check the two directions at compile time.

`remove` checks that a tail being moved has an in-range slot pointing
back to the tail. A different generation at that slot could otherwise
hide an unrelated live key. On mismatch it returns `None` before any
write. The victim already points to an earlier row, so the inverse
check proves the two slots differ. Removing the last row skips this
check. Call `remove_at` directly with a proven dense index, two
in-range slots and distinct slots if moving. It calls `swap_remove` on
both live columns. Both shrink by one. The contracts describe the
returned value, the cleared slot, the replacement key and component,
and the repaired inverse entry. [Entry key fields](../../docs/CONTRACTS.md#entry-fields-as-slot-indices)
restrict sparse writes to the original two slots.

The [caller](main.hue) removes slot 1, moves slot 5 into its row and
reuses slot 1 with generation 8 from the checked successor. Reads and removal using generation 7
must fail. This covers one sequential store. An arbitrary missing or
corrupt mapping can hide a live key. These contracts do not establish
global uniqueness, completeness, generation issuance or concurrent use.

Run `cargo test --locked --test lookup_witness --test entry_fields --test inline_prefix_cache
--test std_stress`. Include ignored tests with a native toolchain for
the [stress matrix](../../docs/STANDARD_LIBRARY.md#fast-paths-and-their-tests).
The runner substitutes [a second driver](../../tests/fixtures/std_stress_sparse_store.hue)
for `main.hue` with the same two modules. It checks every four-step
schedule of removals and reinsertions over four logical keys. It
proves the exact increment of the selected counter and queries every older generation
after each step. A private
copy clears the final repaired entry and must exit 22.
The [survival driver](../../tests/fixtures/std_stress_sparse_survival.hue)
proves that a previously found, separate row and its inverse entry survive
`remove_at`. It also reads every original key after each trial. Hiding a
different live key on the final trial must produce exit 23.

Run `cargo test --locked --test inline_prefix_cache removing_by_key`
for the [preservation proof](../../docs/CONTRACTS.md#preserving-a-key-across-removal).
The test verifies this generic method body with an arbitrary other live
key, once below the tail and once at the tail. The key, generation and
component survive even when the row moves. The public ABI is unchanged.
For a stale generation in that same slot, a separate proof establishes
refusal and preserves the live occupant at its original row.
The [runtime model](../../tests/fixtures/std_stress_sparse_keyed.hue)
checks the occupant immediately after each of 40 stale requests, and
all surviving rows after each valid removal. Reinstating the weaker
slot comparison gives exit 31. Corrupting a component after either
operation gives 32.

The [public caller](../../tests/fixtures/std_stress_sparse_refusal.hue)
uses the ordinary two-argument call. It proves that refusal preserves a
live key, its inverse and its component. It exercises a stale generation,
an out-of-range request and a successful tail move. The wrong initial
component control exits 33. Run `cargo test --locked --test inline_prefix_cache refusal`
for the matching cache and alias regressions.

The [stationary observer](../../tests/fixtures/std_stress_sparse_stationary.hue)
checks the public success path. With three rows it removes the first
and reads the middle, then removes the last and reads the remaining row.
It proves the inverse, full key and component for any live non-tail row
with a different slot. The wrong component control exits 37.
Run `cargo test --locked --test inline_prefix_cache stationary_key` to
exercise the tail guard, each delegated write limit and alias invalidation.
The [generic proof](../../tests/fixtures/sparse_stationary_generic.hue)
also checks the component's origin for any Copy payload. Changing that
origin to the entry tail or overwriting the survivor with the removed
value must fail. The keyed runtime model detects a write to the **new**
last component with exit 32.

The [moving observer](../../tests/fixtures/std_stress_sparse_moving.hue)
checks a stale request and two successive tail moves. It proves the
new inverse, generational key and component at the old victim row.
The wrong second component exits 43. The [generic version](../../tests/fixtures/sparse_moving_generic.hue)
proves entry-value identity through the updated inverse on either outcome.
Run `cargo test --locked --test inline_prefix_cache moving_tail` and
`python -B benchmarks/systems/sparse_refusal.py HUE moves` with a staged
Windows compiler for the 24 moving cases.

Start with the [combined proof](../../tests/fixtures/sparse_survivor_generic.hue)
to see both cases around a single public call. It tracks one live
association and an unrelated in-range victim coordinate. The method
still checks the requested generation and can refuse the update.

The [stale observer](../../tests/fixtures/std_stress_sparse_stale.hue)
proves that an older or newer generation at the live slot must fail
before branching on the result. The [generic proof](../../tests/fixtures/sparse_stale_generic.hue)
also keeps the original component. Run `cargo test --locked --test
inline_prefix_cache stale_public` for changed generations, aliases and
invalid inverse bounds. Run `python -B benchmarks/systems/sparse_refusal.py
HUE stale-grid` for 40 stale attempts followed by live removals. These
tests assume distinct generations. They do not establish freshness
after generation wraparound.

For any distinct request, start with the [unrelated-key proof](../../tests/fixtures/sparse_unrelated_generic.hue).
Only the observed key needs a live mapping. The requested mapping may
even select the observed row incorrectly. Check the component at the
**exit** inverse because a successful removal can move the tail.

Run `cargo test --locked --test inline_prefix_cache unrelated_live_key`.
The proof requires the exact entry inverse. A weaker upper bound is insufficient.
Substituting the requested key for the surviving key fails identity (HUE-M009).
Reading the old tail row on exit fails bounds (HUE-M002), even with the
correct old component as the comparison value. The test compares clean and
cached diagnostics and rechecks the original source after these mutations.
