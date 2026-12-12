# Engine scene

This sample checks a small scene update with an inline integer vector, a transform and an owning mesh. A macro constructs the spawn position. The scene verifies two writable pointers to one coordinate, reads a concrete trait's contract, and uses exhaustive `Option` matching for a layer lookup. Moving the mesh transfers cleanup while a slice remains valid. Explicit destruction happens after its final read.

```powershell
cargo run -- verify examples/engine_scene --assume-allocation-success
cargo run -- expand examples/engine_scene --assume-allocation-success
cargo run -- symbols examples/engine_scene --json --assume-allocation-success
```

The allocation flag makes this a conditional frontend check. The sample performs no native rendering or resource upload. Generic dynamic collections, user-defined enum variants, procedural attributes and compile-time reflection belong to later milestones. [Frontend milestones](../../docs/FRONTEND_MILESTONES.md)
