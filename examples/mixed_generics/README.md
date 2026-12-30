# Mixed explicit type/value generic calls

`fill::<u16; 3>(7)` fixes both type and extent. In `fn twice<T: Copy; N>`, the call `fill::<T; N*2>(value)` forwards the current type and computes a new constant extent. Nested array types in the type section and multiple value arguments are supported; all type arguments are required in this explicit form. Existing numeric-only calls still infer types. Wrong explicit type/value counts, invalid ownership types and mismatched shapes reject.

Verify with `hue verify examples/mixed_generics/main.hue --deny-trust --deny-unchecked`; build C/Cranelift dev and release and run the result.
