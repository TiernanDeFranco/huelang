# Typed metaprogramming in user functions

Run `hue run examples/typed_staging` or inspect the generated instructions
with `hue ir examples/typed_staging --cranelift`.

- `choose<T, B>` picks a body based on two types. Only the `i32, bool`
  instance has a runtime branch, for the actual Boolean input. Repeated
  calls on the same pair share a specialization.
- `type_code<T>` uses `#match` with type cases and a final wildcard. No type
  tag or runtime type switch is emitted.
- `fields_equal<T>` emits direct field projections through
  `#for field in fields_of[T]` and `field.get(record)`. The two records in
  the example generate two and three comparisons, respectively.
- `write_pair<T>` uses `#[assert(field_count::<T>() == 2)]` and generates
  two writes. The caller's buffer length and the generated writes are still
  checked. Changing the counter step to two produces an out-of-bounds error.

No standard-library hook is needed. The compiler creates a concrete body for
each requested Copy type combination, resolves its staged control, and
verifies the resulting function before emitting it. Reflection here covers
named structs whose fields are all accessible at the generator. The field
descriptor is compile-time-only and projects a field of its original record
type. No runtime field names, type tags, or metadata are required.

This is a bounded first pass: directly called staged generics and calls
from one staged specialization to another are supported. A still-abstract
generic wrapper needs a staged branch of its own to defer checking until
concrete arguments arrive. Contracts on the signature are checked in their
ordinary scope, not staged per type. `#match` accepts scalar/type comparisons
with a required final wildcard, not arbitrary type destructuring. Existing\ncompile-time Boolean, Option and enum value matches still use their original\npattern rules. Qualify a type via an imported local name if a qualified case\nwould be ambiguous with an enum variant.

See [programmable compilation](../../docs/PROGRAMMABLE_COMPILATION.md) for the compiler event interface and build-driver roadmap.
