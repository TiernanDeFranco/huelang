# Memory verification and native elision

Hue verifies the original typed control-flow graph. Runtime lowering consumes the verified program and its branch evidence. Both native backends share this pass, and every build first checks the same source obligations.

## Origins and effects

Polonius tracks loans flowing through origins at points in a control-flow graph and uses cheaper approximations where they suffice. Hue follows the storage identity through values and checks permissions and lifetimes at each operation. Sequential writable aliases can share an origin. [Polonius loan analysis](https://rust-lang.github.io/polonius/rules/loans.html) · [Polonius design update](https://blog.rust-lang.org/inside-rust/2023/10/06/polonius-update/)

A checked projection carries a record field, exact element, or a bounded range of possible elements. A pointer snapshots the possible position when created. Later changes to the index variable cannot move it. Writes discard facts for overlapping positions. Function summaries retain exact array and slice projections where established. A caller maps those positions through the actual view offset. Unresolved effects conservatively cover the containing storage. [Write footprints and cache rules](WRITE_FRAMES.md)

## Local storage

The optimizer first checks for relevant typed scalar references. It resolves single-definition alias chains to their local roots and checks all their runtime uses for address exposure. A reference whose uses only read or write through the verified location can become a direct operation on the local. The source verifier has already checked the backing lifetime for every reached use, including across branches and loop edges. Cranelift can keep the promoted local in SSA. C receives ordinary scalar operations.

Reassigning a reference, borrowing the address of an alias, comparing or passing its address, and other uses outside this subset preserve storage and ordinary pointer lowering. Calls and foreign interfaces keep existing lowering and checks. The pass supplies no exclusive-access metadata. A checked constant compound assignment can fold after promotion. The pass can also split small local record and array literals into scalar slots where all accesses select known fields and the aggregate address is unobservable. [Native example](../examples/memory_elision/main.hue)

The exact-capacity verifier establishes the outcome of many local appends automatically. When it proves `try_push@` succeeds on every reaching state, it has proved a spare slot in the existing buffer. Native lowering evaluates the candidate, initializes the slot and advances the length directly. A potentially allocating append still runs its fallible path. Source-level view invalidation on successful insertion applies in both cases.

## Proofs and controls

`hue lint` reports a repeated adjacent scalar assertion as `HUE-L008` when it proved both sites and both read the same values. A supported source edit removes the repeat only after the entire project checks again. Public preconditions and guarantees remain part of the checked interface.

```powershell
hue ir examples/memory_elision --cranelift --release
hue ir examples/memory_elision --cranelift --release --no-storage-elision
hue build examples/memory_elision --backend cranelift --out sample.exe --timings --json
```

`--no-storage-elision` disables native local promotion and the new aggregate splitting for comparison. Mandatory verification, proof erasure and other lowering rules still apply. Native timing JSON reports the number of promoted storage roots and eliminated temporary shared-owner count pairs. [Measured machine code and timings](../benchmarks/MEMORY_ELISION.md) · [Shared ownership elision](SHARED_ELISION.md)

Alias joins with differing roots, analysis for arbitrary raw pointers, transformation of shared atomic operations, general loop-invariant motion, and alias-directed vectorization remain outside this pass. Validated sequential and interprocedural cases supplement the bounded verifier model. [Verification and test scope](VERIFICATION.md)
