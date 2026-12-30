# Generic key + independent payload

A concrete receiver implementing `Key` statically selects the trait witness;
other type arguments independently infer and remain ordinary Copy generics.
The compiler specializes the receiver and renumbers the remaining type parameters,
without dynamic dispatch or erased primitive-width storage. This is one reusable
prerequisite for `Map<K,V>`, not a completed map implementation.

Verify the example and `examples/generic_keyed_packet` with `hue verify --audit
--deny-trust --deny-unchecked`. All four C and Cranelift dev/release builds of this
example executed successfully. The two independent payload type example executed
under both release backends. Focused Rust suite: 5 tests passed, including warm
selected-implementation invalidation; 27 existing example checks matched the
previous compiler with no diagnostics. Warm/cold negative controls reject missing
Copy (HUE-R009), pointer payload/no Key implementation (HUE-T015), and a mismatched
result type (HUE-T004).

Restrictions still explicit: the primary interface-bound parameter must appear
first and drive the first runtime argument; additional parameters must be Copy.
Second interface bounds, inferred associated output with independent Copy params,
bounded inherent implementations and owned generic payloads remain work ahead.
