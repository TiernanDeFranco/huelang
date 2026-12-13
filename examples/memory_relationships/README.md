# Memory relationships

Start with [the caller](exported/main.hue) and [its dependency](exported/logic/lib.hue).
The caller checks an index in packet slot 1. The dependency receives a
**writable** view covering slots 1 and 2. Its private helper changes only
slot 2, so the check on slot 1 is still useful. Change the helper's argument
from `pair[1..2]` to `pair[0..1]` and the very same caller can no longer
prove the lookup. No user-written write list is involved.

Three relationships to trace from source to checks:

1. [Generation revalidation](exported/README.md): a private payload write
   preserves a runtime guard. A generation write requires a fresh check.
2. [Moving a real owner](owner_slot.hue): take a job, process it, and
   either cancel or restore. [Rejected variants](owner_slots_fail.hue) cover
   reading the hole, duplicate ownership and a missing control-flow path.
3. [Scoped workers](workers/README.md): use both halves of a dynamic
   partition and then immediately reuse the seam. Native completion is an
   explicit trust boundary.

## Run the catalog

From the repository root, with the current Hue CLI:

```text
hue verify examples/memory_relationships/exported --json
hue run examples/memory_relationships/copy_prefix.hue --backend c --out copy_prefix.exe
hue run examples/memory_relationships/split.hue --backend cranelift --out split.exe
hue test examples/memory_relationships/identities_fail.hue --json
hue run examples/memory_relationships/owner_slot.hue --backend c --out owner_slot.exe
hue test examples/memory_relationships/owner_slots_fail.hue --json
hue test examples/memory_relationships/workers/checks.hue --json
cargo test --test memory_relationships --test worker_relationships --test native_ownership
cargo test --test memory_relationships --test worker_relationships --test native_ownership -- --include-ignored
```

The last command also runs the native matrix. On Windows, point
`HUE_TEST_PORTABLE_CLI` at a freshly built packaged Hue executable with its
native tools. Use the same source revision as the Cargo tests.
The [main test index](../../tests/memory_relationships.rs) and
[scoped tests](../../tests/worker_relationships.rs) cover **35 positive
programs**, including reusable examples elsewhere in this tree. They pin 41
`#assert_fail` blocks to a diagnostic, operation and explanation, compare
clean and incremental checks after edits, and mutate two dependency bodies
in a scratch package. Expected failures are never executed. A check that
fails for a different reason is not a passing regression.

Of the positives, 29 checked programs and five programs with trusted native
adapters are in the native matrix (34 programs on two backends). One more
is checker-only. A native success checks that program's observable results,
not every possible input. Zero assumptions about allocation success are
needed by this catalog.

## Does this state belong to this instance?

[Two scripts](script_state.hue) each contain a `State` with `ticks == 7`.
The call must supply the instance's actual field. Testing equal ticks would
accept the crossed call, as the [regression test](../../tests/memory_relationships.rs) demonstrates.

```hue
fn read(script: &Script, state: &State) -> i32
    req: [!Disjoint(&(*script).state, 1, state, 1)]
{ (*state).ticks }
```

| Call | Checker result |
| --- | --- |
| `read(&a, &a.state)` | Pass |
| `let saved = &a.state; read(&a, saved)` | Pass through a copied reference |
| `read(&a, &b.state)` | HUE-M009, [crossed call](identities_fail.hue#L71) |
| `let copy = a.state; read(&a, &copy)` | HUE-M009, fresh storage |

Both references here cover exactly one live, nonempty, whole `State`.
In this layout their ranges overlap only when they designate the same
field. The runnable example names that predicate `SameState`. Overlap alone
does not establish identity for arbitrary slices. Nor does this check track
a logical instance across replacement of a field in the same storage.

For writes, `dispatch` takes one `&mut Script`, derives the target, checks
the relation with `#assert` and passes that same reference to `tick`.
Redirecting the target to a local copy fails the assertion. At runtime
only A changes to 8. A standalone `tick(&mut State)` has no instance
parameter against which to check a pairing.

### Current boundary

Hue rejects direct reference equality with HUE-T006. A function taking
both `&Script` and `&mut State` hits the writable-call restriction (HUE-M090).
Even this read-only wrapper loses the relation at the inner call (HUE-M009).

```hue
fn forward(script: &Script, state: &State) -> i32
    req: [SameState(&(*script).state, state)]
{ read(script, state) }
```

The caller knows the concrete field. The wrapper starts with two abstract
references and cannot reuse negated disjointness as exact identity.
A small general extension would be a proof-only `SamePlace(p, q)` for
same-typed, sized references. Prove it from a live storage identity and
the same field or element path, and retain that equality across verified
calls. Preserve each reference's own permission and invalidate stale
paths on rebinding or storage death. Supporting a mixed writable pair
would also require applying writes through both aliases in the checker.

## Read the examples as pairs

The labels below refer to these diagnostic files in block order:
[relationships](relationships_fail.hue), [identities](identities_fail.hue),
[initialization](initialize_fail.hue), [lifetimes](lifetimes_fail.hue),
[states](states_fail.hue) and [boundaries](boundaries_fail.hue). Each block
is an independent program with a comment at the failed operation. The
three existing [failure-type pairs](../failure_types/README.md) are also
checked here.

| Question | Passing program and evidence | Contrast |
| --- | --- | --- |
| Can a runtime value become a valid index? | [Guard → contract → index](../contract_calls.hue). The fallback also meets the postcondition. | `req` is a caller obligation, not an automatic runtime check. |
| Is a physically present slot occupied? | [Arena](arena.hue): prove `key < used <= capacity` and reject a malformed count at runtime. | Relationships 1, M001: `key < used` alone is insufficient. |
| Which table is a returned index for? | [Selection](selection.hue): present implies in range for this slice. Copy the index before clearing the option. | Relationships 2, M006: a tag can change through an alias. |
| Can an index survive an overlapping writable call? | [Packet](exported/main.hue): a private helper writes a different slot. | Identities 4, M009: a write to the selected slot invalidates the guard. |
| Can another reference observe an ordered write? | [Overlapping windows](../valid/slice_aliases.hue) and [copied cursor](../failure_types/memory_alias_fixed.hue). | [Stale cursor](../failure_types/memory_alias_fail.hue), M001. Snapshot the scalar if the original value is wanted. |
| Can two mutable regions share a backing? | [Guarded split](split.hue) and [nested disjoint windows](../failure_types/memory_disjoint_fixed.hue). | [Overlapping ranges](../failure_types/memory_disjoint_fail.hue), M009: the called API requires full disjointness. |
| Does changing a record revoke its ID? | [Slot](exported/main.hue): updating payload preserves generation equality. | Identities 3, M009: revalidate after generation changes. |
| Can the same coordinate identify new storage? | [Arena reset and pool release](../manual_storage/main.hue); [generation-checked links](../inline_scene/scene.hue) retire before wraparound. | [SlotMap](recycle.hue) verifies stale-key absence; identities 2, M006 rejects extracting it. Native SlotMap is not supported here. |
| Can a generic helper temporarily remove a job? | [Take and restore](take_restore.hue) specializes for a record and a bool. [Buffer edits](../valid/buffer_edit.hue) cover replacement and missing slots. | Identities 1, M006: recheck occupancy after removal. These are Copy values, not arbitrary owners or exclusive leases. |
| Can a job move out and back without a copy? | [Owner slot](owner_slot.hue) moves an optional owner by value. Cancellation releases the active job; resuming returns the same allocation. | [Owner failures](owner_slots_fail.hue): moved binding (M003), empty option (M006), and occupied or possibly occupied destination (M008). |
| When can a batch's buffer be reused? | [Scoped reuse](workers/main.hue) reads and rewrites a slot after submission returns and before closing the pool. | [Worker failures](workers/checks.hue): overlap, shared-state writes, escape and expired backing. |
| Is raw writable storage readable? | [Typed initialization](../valid/reference_first.hue): initialize, then form checked views. | Initialization 3, M009: a second initialization is not a normal overwrite. States 4, T005: a read-only access path cannot write. |
| How much is initialized? | [Fresh prefix](../initialized_prefix/main.hue) with separately checked producer; contrast [update of live storage](../symbolic_loop/main.hue). | Initialization 1, M002: capacity is not initialized length. Initialization 2, M090: skipping the first slot fails the coverage rule. |
| Can input determine output? | [Copy a prefix](copy_prefix.hue): separate storage, enough source elements, zero-based stores. | Relationships 4/5: source bounds (M001) and overflow (M007) are independent obligations. |
| What survives a move? | [Cleanup](cleanup.hue) and [recoverable allocation](../recoverable_heap/main.hue): move the owner, not the pointee. | Lifetimes 2–4, M003: early drop, consuming callee or reuse of moved binding. |
| What survives a scope? | [Copy out the scalar](cleanup.hue). | Lifetimes 1, M004 and states 2, M003: neither a returned pointer nor a copied slice extends storage lifetime. |
| What if allocation fails? | [Scoped providers](../scoped_allocation/main.hue), [grow a separate fixed buffer](../owned_buffer_growth/main.hue). | States 3, M006: handle refusal before taking ownership. [Allocator instrumentation](../../tests/native_ownership.rs) separately checks release counts. |
| Which changes preserve a view? | [Data stack append](../data_stacks/main.hue) keeps backing. [Refused growth vs success](../failure_types/memory_lifetime_fixed.hue) keeps a snapshot and rebuilds a view. | States 1 and [saved heap window](../failure_types/memory_lifetime_fail.hue), M003: pop/reuse and successful growth invalidate old views. |
| Can a static field or variant be assumed unchanged? | [Cross-module static effects](../static_storage/main.hue) and [variant-specific methods](../variant_methods/main.hue). | Relationships 3, M009 and states 5, M099: a changed counter or replaced enum needs fresh evidence. |
| What does a trait view retain? | [Trait collections](../trait_collections/main.hue): the same descriptor observes a later change to its concrete object. | A descriptor is a view, not a frozen value or an owner. |
| What crosses suspension? | [Copied task input](copied_task.hue); [join, race and cancellation](../async_children/main.hue). | Boundaries 1, A002: captured references are outside this task model. |
| What crosses a worker boundary? | [Scoped partitions](../parallel_particles/main.hue), [map and reduce](../parallel_pool/main.hue), [thread](../thread/main.hue), [bounded channel](../worker_channel/main.hue). | Boundaries 2/3, M009 and F014; states 6, F021: separate inputs from outputs, join before reuse and never dispatch on a closed handle. |

## What the checker does and does not establish

**Checked Hue.** [Buffer take/push](../../std/src/collections/buffer.hue)
is ordinary generic Hue source. A caller can rely on supported proved
postconditions and inferred effects, not every fact visible in a callee's
body. For example, the copy contract proves initialization and count, not
element equality; native checks sample actual values. No runtime bitmap is
needed. The [loop rules](../../docs/SYMBOLIC_LOOPS.md) explain the limits.

**Owner slots.** The [release-count regression](../../tests/native_ownership.rs)
checks that a cancelled job is released before the next allocation and
the restored job is released exactly once. In safe Rust this pattern could
use an ordinary move and reassignment, or `Option::take`. Unlike a take
that writes `None` as part of the operation, Hue's consuming `.inner()` leaves
the old binding moved. Assign `None` if absence needs to be observable.
[The rule](../../docs/MEMORY_MODEL.md#refilling-an-owner-slot) is about
whole local owners, not removing arbitrary elements from a table.

**Trusted native.** The five worker programs report `CONDITIONAL`, not
`VERIFIED`. Hue checks caller obligations such as separation, released
handles and the supported worker bodies. [Partition](../../std/src/parallel/disjoint.hue),
[thread](../../std/src/thread.hue) and [channel](../../std/src/thread/channel.hue)
declarations rely on their native implementations for synchronization,
resource cleanup and conformance to their effects. A passing execution is
not a proof of the C implementation, all thread interleavings or arbitrary
binary dependencies.

## From a failed check to a decision

- **Invalid operation.** A known vacant slot, a returned local address or
  an already released handle needs a code change, not a new assumption.
  For example, retain the newly issued key instead of extracting a stale one.
- **Missing proof.** A caller-provided occupancy count needs a capacity
  check. A producer indexing a second slice must also relate the lengths;
  `Disjoint` alone says nothing about size. Guard or require that relation.
- **Checker improvement.** The arena example originally verified only when
  checking capacity first. Both orders now work using a bounded lookup of
  the same intermediate value's upper limit. Both non-strict comparisons
  still allow an index equal to capacity and are rejected. Changing the
  intermediate through an alias cannot complete a proof about its old value.
- **Checker improvement.** The fresh-prefix rule used to reject even a
  disjoint input with enough elements (M090). The checker now admits one
  immutable integer slice, checks the indexed read and arithmetic on an
  arbitrary iteration, and still requires one store to every output slot.
  Removing the proof or reading the unwritten destination is tested.
- **Limits, not evidence of a bad program.** A redundant conditional
  around every store, a producer that stops short of its destination, or a
  caller that wants quantified equality needs a richer loop summary. For now,
  supply exactly the writable range. A potentially mutating call on the
  right of `||` may fail M090 even when the intended sequence is valid;
  [separate the control-flow edges](take_restore.hue). A scoped async join
  with caller references would need lifetime evidence through cancellation.
  Partial moves from arrays or record fields and replacement through
  a writable reference still need finer tracking. [SlotMap](recycle.hue) needs native layout and lowering
  (N003 on both backends), not a weaker proof rule. Use [inline slots](../inline_scene/scene.hue)
  for a runnable generation-checked alternative.
