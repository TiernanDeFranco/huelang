# Scoped implementations across packages

Both adapters provide an implementation of `Bar` for `Foo`. The application selects `A` for ordinary calls. `B::Bar::bar` explicitly selects `B`. The generic `outer` helper forwards the choice to `inner`, and `A::read` keeps the choice from its defining module.

```powershell
cargo run --offline -- verify examples/scoped_traits --package app --clean
hue build examples/scoped_traits --all --jobs 4
```

The build can start `model` and `protocol` together. The two adapters can build in parallel once their dependencies finish, followed by `app`.

Remove `use impl A::Bar for Foo;` to see the ambiguity report and selection suggestions.
