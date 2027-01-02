# Mixed trait input and output witnesses

`Graph<Input>[Node]` separates caller-provided `Input` from the implementor's selected `Node`. The same receiver may implement `Graph<u32>` and `Graph<u16>`, but two implementations of `Graph<u32>` for that receiver overlap even if they choose different outputs. A generic bound selects the caller input application; optional bracket constraints are checked against that application.

`G[Node]` projects from the selected bound. An unqualified concrete projection must identify one application in scope: `Single[Node]` is valid, while `Counter[Node]` is ambiguous here. A generic implementation that binds its caller input only through that input needs an explicit trait bound; the receiver alone cannot infer an application.

```sh
hue verify examples/associated_mixed_witness --deny-trust --deny-unchecked
hue build examples/associated_mixed_witness --backend c --release --out mixed-witness
```

Concrete exported providers use the existing scoped witness selection policy; see the neighboring scoped witness example. Declared output bounds/defaults and signature inference are supported; see the associated output constraints example. Independently inferred caller inputs at an unqualified open-pattern method call remain separate follow-up work. Two independent directly bound receivers may now each specify concrete caller inputs and output constraints; see the pair example.
