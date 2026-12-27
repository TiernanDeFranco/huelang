# Checked buffer bounds

The caller supplies initialized fixed storage. The generic reader takes
`&[T; 4]`, a separate bounds record and a live index. The type declares
`len <= capacity <= 4`. A checked predicate and the ordinary array rule
establish the access without a runtime guard in the reader.

The constructor accepts symbolic values. A trait implementation in another
module resets both fields together. The library deliberately exposes both
fields. Private fields still require access from the declaring module.

This example uses a generic function over separate storage. It does not imply
that open generic record declarations work or that arbitrary raw bytes are
initialized.

Run `hue verify examples/record_invariants --audit --deny-trust` and inspect
`hue ir examples/record_invariants --cranelift --release`.
