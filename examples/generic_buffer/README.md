# Fixed inline Buffer

Run `hue verify examples/generic_buffer --audit --deny-trust` and
`hue run examples/generic_buffer` from the checkout. Exit 0 means the two
concrete readers and the truncated write produced the expected values.

[model.hue](model.hue) owns the type and symbolic predicate.
[ops.hue](ops.hue) uses package-visible fields in a separate generic impl.
[main.hue](main.hue) exercises u8 and i32 with four initialized slots each.
No allocator or raw address is required. The verifier rejects a fifth live
slot, shrinking capacity below length, and an index beyond the new length.
See [the regression tests](../../tests/record_invariants.rs).
