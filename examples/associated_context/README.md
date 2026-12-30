# Generic associated context

A direct call on a concretely annotated `Boxed<T>` selects a generic associated implementation without a separate `Bundle<Boxed<T>>::First` witness. The output layout is correctly specialized inside `Context<T::First,T::Second>`. No runtime dispatch or allocation is introduced. The example checks three distinct layouts, with local, reference-parameter, inferred factory-return and nested-branch discovery.

`hue verify examples/associated_context/main.hue --deny-trust --deny-unchecked`; build and run with `--backend c` and `--backend cranelift`, both development and `--release`. This early discovery subset uses actual declared return layouts and lexical bindings in nongeneric bodies; it does not speculate on arbitrary inferred generic constructors or pattern-bound types.
