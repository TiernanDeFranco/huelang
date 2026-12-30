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


## Direct native scalar inlining and fresh destinations

Cranelift release lowering inlines a bounded pure scalar leaf when the
original summary is independently verified and the optimized body is a
single expression return (or its one synthetic return-local initializer).
The expression must use only scalar parameters, literals, scalar operations
and casts, with no calls, memory accesses, ownership or other effects.
Arguments are evaluated once, left to right, into caller SSA values
before evaluating the leaf body. A 24-node callee limit and a 192-node
budget per caller bound this pass. No assumptions about arbitrary callees
or dynamic calls are made. Development keeps the ordinary call.

For pointer-free Copy records and inline arrays, native lowering can write
literal initializers straight into a newly declared local, recursively
constructing nested fields. Internal, independently verified indirect-
result calls can receive that fresh local or field as their result address.
For an exact literal construction followed by returning its synthetic
local, the internal hidden result address is used directly without creating
a local stack slot. These optimizations also run in development.

Fresh record/array argument expressions and independently verified internal
constructors may also initialize the by-value snapshot directly at a
statically resolved Hue call. The snapshot still precedes evaluation of
later arguments; no existing caller storage is passed by reference. For
unrecognized constructors, the ordinary construction and copy remain.
The foreign ABI, indirect dispatch, captured trust predicates, pointerful
or owning values, ordinary assignments, and existing lvalue arguments
retain their prior path. A separate mutable argument can change the
original after the snapshot, including inside the callee, but cannot
change the snapshot. Both cases are covered by native regression tests.
The two-call example in `fresh_aggregate_arguments_have_one_snapshot_each`
now uses two explicit Cranelift stack slots rather than five.
`--no-storage-elision` still compares local promotion/aggregate splitting,
not these fresh-destination improvements.

### Projected value snapshots

For independent pure scalar-returning leaves, the release Cranelift
backend can inline reads of fixed fields of fully initialized pointer-free
Copy records and constant elements of inline arrays. It computes concrete
layout offsets with checked arithmetic, limits projection depth to eight,
and selects at most eight distinct scalar inputs under the same 24-node
leaf and 192-node caller budgets. Each original argument is evaluated
exactly once in source order; its demanded scalars are loaded before the
next argument can modify the original allocation, then supplied to the
inlined expression as SSA values. This avoids copying an entire by-value
record even if the caller has an existing local. No address is exposed and
unused argument evaluation is retained. A fresh literal or constructor
may still materialize its value before the projection loads unless the
controlled constructor-fusion path below applies.

Dynamic indices, address-taking, mutable effects, reference/owning/prefix
values, foreign/indirect calls, conditional proof summaries and multi-block
bodies retain their ordinary path. The actual callee ABI is unchanged.
Tests cover a nested constant inline-array access, a dynamic-index fallback,
and a copy followed by an aliased mutation during argument evaluation and
inside a callee. The C backend retains its ordinary lowering.

### Pure constructor fusion

When a projected consumer receives a freshly returned record/array directly
from an independently verified internal constructor, the Cranelift release
backend can bypass the aggregate completely. The constructor must be a
single literal-return body with scalar arguments and only total scalar
literals, parameter reads, boolean not and integer bitwise operations in
fields. It must contain no calls, memory reads, owning values, allocation,
explicit checks or prefix/uninitialized records. Native layout projection
validates nonoverlapping concrete scalar fields and exact type/offset match.
The scan is bounded by 1,024 nodes, 256 fields, and depth eight; selected
field expressions consume the existing bounded caller inlining budget.
All constructor arguments, including unused ones, are evaluated once in
source order. Only demanded pure fields are computed before the consumer's
next argument. Ordinary arguments, effects, dynamic accesses, invalid
layouts, excess budget, and indirect or foreign calls fall back. The
constructor and consumer functions retain their normal ABI; no changes to
verification, alias rules or C output are required.

### Straight-line scalar bodies

Release native inlining now accepts independently verified, single-block
scalar functions beyond a single return expression. A body can initialize
scalar locals, assign directly to scalar locals, end scalar lifetimes and
return a scalar expression. It must have at most sixteen locals (including
no more than eight parameters), twelve instructions and a 48-node cost
including instructions. All scalar arguments are evaluated exactly once in
source order before the inlined body runs. Existing scalar-variable lowering
executes the original statements in order in a temporary caller SSA scope,
without moving their semantics to the verifier or changing a callee ABI.
No address observations, external state, calls, indirect dispatch, runtime
check instructions, or ownership are admitted. A caller has a shared
192-node inlining budget; development keeps the ordinary call.

### Whole-control-flow scalar facts

After mandatory verification, propagate exact literals for locally unaliased scalar values across the ordinary control-flow graph. The join keeps a value only if every reached predecessor agrees. Equality/inequality and Boolean edges contribute direct local facts; loop backedges participate in the fixed point and can remove facts. A direct mutation or lifetime end kills a fact; addresses, calls, mutable statics, memory operations, strict floating-point arithmetic and potentially invalid integer arithmetic do not produce speculative constants. The bounded worklist returns no cross-block result if it cannot converge within its budget. Both native backends reuse the same shared optimized IR. This is automatic over non-specialized code, preserving proof/trust diagnostics and without inserting runtime checks.

### Total scalar loop invariants

Native optimization identifies natural loops in a bounded reachable control-flow graph, with an exact single preheader and converged dominators. Only stable unaliased scalar operands with dominating definitions and a conservative lifetime check qualify. A small range calculation from the full source types establishes that the moved integer expressions are total for every possible input, including when the loop is empty. Checked division/remainder, memory reads, calls, mutable state and strict floating-point computation are not speculated. The most costly pure subexpression is moved, and structurally equal computations within the loop share one binding. Existing canonical cursor/limit initialization suffixes are preserved if moved bindings do not depend on either control value, retaining the vector-loop matchers. A graph/local-count budget avoids unbounded optimizer work. This is native IR simplification, not a new source-level safety guarantee.
