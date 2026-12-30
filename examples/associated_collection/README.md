# Inferred associated types in generic functions

One checked `Collection` trait declares an associated `Item`. `read<C: Collection>` returns `Option<Collection<C>::Item>` and forwards through the statically selected method. `forward<C: Collection>` uses the shorter `C::Item` projection. The same generic helpers are independently specialized for `ByteBag` (u8) and `PacketBag` (two u64 fields), including Some and None values. No heap allocation, dynamic dispatch, trust or unchecked code is required. Both helpers keep the index precondition from the trait.

```sh
hue verify examples/associated_collection --deny-trust --deny-unchecked --audit
hue run examples/associated_collection --backend c --release
hue run examples/associated_collection --backend cranelift --release
```

The executable exits zero when both associated layouts, forwarding and optional values work. This builds on Hue's existing one-associated-type, unscoped-implementation subset; multiple associated types, blanket trait bounds, generic associated types and const-generic function lengths remain separate work.
