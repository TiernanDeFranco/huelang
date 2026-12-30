# Paired component storage

Run from the checkout with a matching Hue compiler and standard library.

```sh
hue verify examples/paired_store --audit --deny-trust --deny-unchecked
hue build examples/paired_store --backend cranelift --release
hue ir examples/paired_store --cranelift --release
```

[Store](model.hue) keeps four entity IDs and four generic components in
separate fixed arrays. Construction writes three zero lengths or indices.
No allocation or array fill is required. The type relates two independent
initialized prefixes and bounds one sparse entry. Zero means absent.
Positions 1 through `entities.len` select a live row.

[The implementation](ops.hue) appends a pair without exposing one new
length to an observer. A caller proves space using only the entity count.
The component read uses that same bound. Each column has its own write
limit and copy guarantees.

Removal invokes `std::collections::buffer::swap_remove` on each live
slice. The predicate `Remapped` covers these cases.

| Previously selected | New selection |
| --- | --- |
| Absent | Absent |
| Removed entity, including removal of the last row | Absent |
| Last entity moved into the hole | Victim's one-based coordinate |
| Any other survivor | Original coordinate |

[The caller](main.hue) selects entity 33 in row three, removes entity 11
and observes entity 33 with component 330 in row one. It checks that entity
22's component stays put. A separate function compares emitted values.
The contract proves the remap inside the method. The caller uses the
verified length and element guarantees. It does not assume arbitrary
disjunctive postconditions can be replayed.

Run `cargo test --locked --test nested_prefix --test std_stress`.
With the native toolchain available, run the stress suite with
`-- --include-ignored --nocapture`. An independent Rust vector model
enumerates all 40 combinations of a nonempty length, a removal index
and a selection. Its expected coordinate comes from looking up the
original selected ID after removal. A deliberately stale selection
must be detected even though it remains in bounds.

This is one sparse entry in a sequential, fixed-capacity store. See the
[sparse store](../sparse_store/) for a table with generation-checked
lookups. Arbitrary entity uniqueness, concurrent publication and external
memory lifetimes have separate proof obligations.
