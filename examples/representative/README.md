# Readings and score

Check the whole directory from the Hue repository root.

```powershell
cargo run -- check examples/representative --assume-allocation-success
```

`main.hue` shows imports from std, an expression macro, compile-time calculation and value bindings. `readings.hue` pairs a caller requirement with a callee guard and uses two writable pointers to the same element before explicit destruction. `score.hue` composes slice contracts and verifies an invariant over fixed inline values.

This example is also the representative benchmark workload. The benchmark edits temporary copies, preserving these sources for readers.
