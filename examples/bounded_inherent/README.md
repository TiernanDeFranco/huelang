# Bounded inherent methods and associated constructors

This uses the real `std::collections::MapKey` policy with the key type and
independent Copy payload in ordinary nominal records. The implementation
header supplies the interface witness. Calls `entry.lookup(&key)` and
`entry.replace(value)` select ordinary compile-time specializations; a
receiver where the key is the second type argument also works. The same
bound implementation cannot be applied to a nominal type without a matching
visible trait witness. Overlapping inherent declarations remain errors.

`hue verify examples/bounded_inherent --audit --deny-trust --deny-unchecked`:
102 verified functions, 213 discharged obligations, zero unchecked, unverified,
conditional or terminating checks. C and Cranelift dev/release pass on Windows.
Cross-package witness selection, missing witness, overlap, and warm session
replacement are exercised by `tests/trait_bound_dispatch.rs`.

This verifies both interface-bounded instance methods and explicit associated
constructors (`Entry::<Key,Payload>::new(...)`) plus a zero-argument associated
function and forwarding from a concrete bound generic function. Even a
zero-runtime-argument call checks the visible key witness; receiver argument
permutation preserves the remaining Copy argument. It is not a complete Map.
Independent additional interface bounds, capacity-parameter plus interface-bound
headers, and multiple mutable views on ordinary records remain follow-up work.
The compiler uses static specialization, not dynamic dispatch.
