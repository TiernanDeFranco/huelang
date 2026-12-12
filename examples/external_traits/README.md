# Implement a trait across three packages

`rules` defines the trait and a generic `read_channel<T: ReadAs<i32>>` function. `model` defines the receiver. `adapter` brings both packages together, implements the trait, and calls the helper. The raw reading goes through generic dispatch. The active/inactive result uses a different trait argument. Imports and aliases refer to the original trait and type identities.

The rules package works with any supported receiver that implements its trait. The model package shares the struct directly. Only the adapter names both. A package that wants to expose one import path can re-export the public pieces it uses with `export use`, provided the imports form an acyclic module graph.

Run from the Hue repository root.

```powershell
cargo run --offline -- verify examples/external_traits/adapter --clean
```

The trait's `channel < 2` requirement proves the array accesses inside both implementations. The generic helper passes its caller's proof to the selected implementation. Try changing either call's channel from `1` to `2` to see it rejected.
