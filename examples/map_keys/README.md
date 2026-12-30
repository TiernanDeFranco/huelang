# Generic collection key policy

`std::collections::MapKey` is a single semantic trait. Implement `hash` and
`equal` for a custom key; equal keys must have the same hash and the policy
must be stable while keys are stored. Hash collisions are allowed and never
stand in for actual equality. Hue verifies the memory/effect contracts, but
this semantic equivalence law is the implementer's responsibility (the
compiler does not claim to prove arbitrary equality or deterministic hashing).

Built-in implementations cover signed and unsigned 8/16/32/64-bit integers,
Boolean and char. Signed values use a zig-zag mapping including MIN. The
internal word finalizer is private. `std::collections::key::{hash,equal}` have
one statically dispatched generic interface; no width-specific public API.

Verified the custom `Cell` (deliberately colliding row hash, actual equality
on row and column) plus scalar extremes in C and Cranelift dev/release. 52
fully proven functions, 166 obligations, zero trust, unchecked or terminating
checks on the example. The independent Python-generated 48-scalar oracle in
`examples/map_key_scalar_oracle` matches both release backends. Freestanding
verification succeeds; no hidden allocation. Unused policy produces no output
size increase on the existing generic std surface (14,336 bytes, exact size
before/after; both return zero). Five existing collection example checks pass.

This is the key policy for the future `Map<K,V>` and `FixedMap<K,V;N>`, not
an implemented general-purpose hash map. No string/owned key implementation
is promised yet.
