# Foreign index

This example crosses one explicit trusted C boundary. `hue_find_index` reads
the final byte of a four-byte array through a raw pointer and returns an
index under the trusted premise `result < 4`. Hue proves `Readable(data, 4)`
at the call. `main` uses the returned index directly and calls the independent
pure `next_index` helper without adding a second bounds branch.

The trust is narrow. Hue does not inspect the C body. The declaration records
the readable extent, result bound, and `Read(data)` effect. The C implementation
must honor those facts and must not retain the pointer. The example does not
claim to prove arbitrary foreign code, pointer validity beyond the declared
extent, or the truth of an incorrect trusted postcondition.

The test-only `HUE_BAD_INDEX` macro makes C return `4`. Use it exclusively
with `--instrument-trust`. The native regression requires a trap in the
faulty child process on both backends. It also checks ordinary and
instrumented builds of the correct implementation.

```powershell
hue verify examples/foreign_index/main.hue --audit --json
hue ir examples/foreign_index --cranelift --release --instrument-trust
cargo test --test trust_instrumentation -- --include-ignored
hue build examples/foreign_index --backend c --out foreign-index-c.exe
hue build examples/foreign_index --backend cranelift --out foreign-index-cranelift.exe
```

The available native target and C toolchain determine which backend builds.
This example uses no allocator and returns `0` on the good native path.
