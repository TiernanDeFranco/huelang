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
inverse entry. Use `next_generation(last)` to compute a candidate
from the last generation actually issued for that slot. The example
tries that candidate before removal to test refusal. Only publish it
after successful reuse. None at the maximum means permanent retirement.
Keep a separate counter per slot when a row is no longer present. The
helper cannot tell if its input belongs to a different table or is stale.

Both the example and the [reuse driver](../../tests/fixtures/std_stress_sparse_store.hue) use
`advance_generation(counters[0..8], slot, retired_generation)` after successful
removal. Only a match below the maximum advances the stored counter.
Replaying the retired generation against that same table must fail. Keep
the increment even if insertion fails. Never reset the table while stale
handles can circulate. Callers serialize access and ensure the slot is
vacant. This is an ordinary load and conditional store, with no atomicity
guarantee. The helper proves the write limit and exact success and refusal
conditions. The [caller proof](../../tests/fixtures/sparse_replay.hue) shows
why a repeated request fails and retains the stored generation. The
driver also compares every live slot to its own model at runtime.
Run `python -B benchmarks/systems/sparse_refusal.py HUE replay` on
Windows to compare code with and without the three replay assertions.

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
