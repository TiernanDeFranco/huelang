# Record invariants

```hue
contract Fits(used: usize, limit: usize) { used <= limit }

#[invariant(Fits(len, capacity))]
#[invariant(capacity <= 4)]
struct Bounds { len: usize, capacity: usize }

fn bounds(n: usize, c: usize) -> Bounds
    req: [Fits(n, c), c <= 4]
{
    Bounds { len: n, capacity: c }
}

fn reset(b: &mut Bounds) {
    (*b).len = 4;
    (*b).capacity = 4;
}
```

The checker proves the comparisons for runtime values. The predicate is
expanded symbolically. The type gains no field, branch or allocation. A
separate impl has exactly the usual field visibility. See the
[cross-file reader](../examples/record_invariants/) and
[paired dense rows](../examples/component_store/).

The [generic Buffer](../examples/generic_buffer/) stores four initialized
elements of a self-contained Copy type inline. Construction proves
`len <= capacity <= 4`. In a separate module, `read` and `write` require
only a live index. `truncate` proves the new length fits and publishes it
in an explicit postcondition. The program exercises byte and signed word
specializations. The test inspects each reader in dev and release IR.
All four elements exist before construction. The length describes the live
prefix of the array and says nothing about uninitialized or external data.
Invariants over a type parameter itself require a more specific model.
Signed integer fields support negative bounds, including the minimum literal
of their declared type. Literals outside the declared integer range are rejected.

```hue
#[invariant(delta >= -2147483648 && delta <= 2147483647)]
#[invariant(scale >= 2 && scale <= 2147483647)]
struct Sample { delta: i64, scale: i64 }

fn normalized(s: &Sample) -> i64 { s.delta / s.scale }
```

The native optimizer can consume independently verified operand ranges without
adding a runtime check. In the example, the result and both operands fit a
signed 32-bit division; they retain their declared i64 interface. If the
narrower signed division could encounter MIN / -1 (including a remainder
instruction's hardware trap), the original wider operation remains. The
verification audit reports available arithmetic optimizer evidence separately
from proved safety-obligation counts.


## Initialized inline prefixes

[Buffer<T>](../examples/inline_buffer/) reserves four elements without
initializing the unused suffix. The record, its generic implementation
and its callers live in separate files.

```hue
#[invariant(len <= capacity)]
#[invariant(capacity <= 4)]
#[invariant(Initialized(data, len))]
struct Buffer<T> { data: [T; 4], len: usize, capacity: usize }

fn example() -> i32 {
    let mut b: Buffer<i32>;
    b.len = 0;
    b.capacity = 4;
    b.data[b.len] = 17;
    b.len += 1;
    b.data[0]
}
```

The type declaration binds one fixed nonempty array of self-contained
Copy values to one `usize` length. Other fields must be integers. The
names are arbitrary. The verifier derives `len <= N` from the physical
array extent `N`. Add a separate scalar clause for a smaller logical
capacity. `data.len()` reports `N`. Reads, ordinary writes and borrows
of elements require `index < len`. A slice must end at or before `len`.
A checked slice can supply the ordinary `Initialized(view, count)`
predicate. A whole-record borrow does not certify the suffix.

* Construct at a named mutable local. Assign each metadata field once
  from a literal or a local immediately after the declaration. Prove the
  length is zero and all scalar clauses hold. A call, branch or return
  cannot split this sequence. The constructor needs visibility of every
  field, including the array.
* To grow, write one whole element at the current length followed
  immediately by `len += 1`. Use a local or direct dereference as the
  base. The two addresses must resolve to the same live record. Compute
  effectful inputs before this pair. The checker proves physical space,
  checked arithmetic and every scalar clause before continuing. For
  integers, `len < limit` implies `len + 1 <= limit` on the checked path.
* An ordinary length store may keep or shrink the prefix. It cannot
  expose new elements. A previous slice retains its original initialized
  extent until the backing expires. Truncation leaves those values in
  storage. A later append can overwrite a value visible through that
  slice. No truncation or append clears the tail.
* Pass the record directly by `&` or `&mut` to a verified Hue function.
  This first rule excludes by-value copies, whole-array borrows and
  replacements, raw record addresses, field aliases that
  could alter the length, and foreign interfaces. Generic element
  specialization is supported. An instance with a partial array cannot
  itself serve as a Copy element. Raw memory, heap ownership, padding
  bytes and synchronization require separate evidence.

A failed length or element proof reports `HUE-M002`. Check `HUE-M001`
for physical append or slice bounds and `HUE-M024` for scalar clauses.
The [element contracts](CONTRACTS.md#initialized-record-fields) extend
these checks through separate generic impls. The length and array field
identities participate in proof reuse. Run
`cargo test --locked --test inline_prefix --test inline_write_limits --test inline_prefix_cache`
to exercise invalid construction, early observations, aliasing, a changed
frontier under warm verification and erasure on the native paths.

### Paired columns

An in-place parent may contain direct children with initialized prefixes
and integer metadata. See the [paired store](../examples/paired_store/).
Each child has its own live length and physical capacity. A scalar
relationship can connect them.

```hue
#[invariant(Initialized(data, len))]
struct Column<T> { data: [T; 4], len: usize }

#[invariant(entities.len == components.len)]
struct Pair<T> { entities: Column<u32>, components: Column<T> }

fn append(p: &mut Pair<i32>, entity: u32, value: i32)
    req: [(*p).entities.len < 4]
{
    (*p).entities.data[(*p).entities.len] = entity;
    (*p).entities.len += 1;
    (*p).components.data[(*p).components.len] = value;
    (*p).components.len += 1;
}
```

* On construction, assign every metadata field across the parent and
  children in one uninterrupted sequence. Each length starts at zero.
  Visibility applies to all fields, including arrays with no initial store.
* Each append independently proves its index, write, increment and child
  clauses. The parent can stay open for the next adjacent append on the
  same evaluated parent. Use a direct local or dereferenced local, the
  child's own length or a proven literal or local index, and a literal
  or precomputed local value. Equality of lengths alone never publishes a slot.
* Between appends no call, borrow, field payload read, assertion, branch
  or return can observe an open parent. Adjacent direct scalar repairs
  still work. For paired shrink, calculate the new length once and assign
  that local to both lengths. Do the data moves while both rows are live.
* Use a shared child borrow for a verified reader. Mutating through a
  projected child whose fields affect a parent clause is rejected.
  Pass the whole parent to the mutator. These rules model sequential
  observation. They provide no hardware atomicity or synchronization.
* Keep in-place parents out of other aggregates, by-value interfaces,
  erased storage, scheduled tasks and C layouts. General nested partial
  initialization and arbitrary heap regions remain outside this model.

Run `cargo test --locked --test nested_prefix --test inline_prefix_cache`.

## Standard library storage

`std::alloc::Reservation` establishes offset below 64 and length in 1..=64.
`scratch::Region` has a positive size. A `pool::Lease` names a slot below
four. Use the existing pure coordinate getters in assertions. The verifier
checks allocation and growth constructors before a handle can escape.
The library still tests the generation, occupied state, active end and
caller-supplied index as required. Handles remain relative to their original
pool or backing storage. A scalar proof cannot distinguish two different
arenas with the same coordinates and generation.

Run `cargo test --test manual_storage` to exercise invalid constructors
and access proofs. With a packaged native toolchain, add
`-- --include-ignored` for reset, refusal, growth, reuse and stale handles.

## Admitted expressions

Use equal-width, equal-signedness integer fields, accessible nested field
paths and representable nonnegative literals. Combine `<`, `<=`, `==`,
`>=`, `>` with `&&` or multiple directives. Predicates must be visible
concrete `contract` declarations with integer parameters and a single
Boolean tail expression in this fragment. They may call other such
predicates. Normal predicate validation still applies. Expansion is bounded
to depth 32 and 4,096 expression steps per directive.

A lemma's conclusion, arbitrary code, staged evaluation, an arbitrary memory
predicate or a quantifier cannot inject a fact here. The direct
`Initialized(data, len)` declaration above has its own storage proof.
Function predicates follow the rules in
[contracts](CONTRACTS.md). Invalid declarations report `HUE-T049`.
The checker does not decide general satisfiability of sets of clauses.

## Boundaries

* Each constructed value must satisfy every clause. Reordering fields in
  the literal does not reorder their meaning. The type's field indices,
  normalized clauses and source spans participate in cache keys.
* Each affected enclosing record is checked at the end of a mutation.
  A mutation may include adjacent direct field assignments of integer
  literals or integer locals, rooted in a local or a direct dereference of
  one. This permits the two writes in `reset`. Other instructions, including
  a copy, a proof, a call, a borrow or a control-flow edge, require restoration
  first. Every early return closes the mutation. Prepare values before
  starting a multi-field change.
* Aliases to a whole record use its evaluated storage address. A mutable
  reference or raw address to a field used by a clause, including a nested
  record on that path, is rejected with `HUE-M090`. Pass the entire record
  to a checked helper. An imprecise projection may require replacing the
  entire element. Unrelated fields retain ordinary access rules.
* Verified parameters may use the relationship. Direct call arguments,
  whole replacements and returns require it. A verified result or a completed
  write with a known footprint can restore symbolic relations. Optional
  payloads require presence first. A local optional record with a fallback
  (`grown ?? old`) keeps the shared nominal invariant after both values
  have been checked. The joined value inherits no branch-specific field
  equality. Loads do not assert invariants anew.
* C-layout structs cannot carry these clauses. Foreign callers must supply
  ordinary ABI data and Hue must validate it when constructing the new type.
  No scalar comparison grants initialization, ownership, alignment, alias
  exclusion or lifetime. Raw memory contracts are a separate proof domain.

An unestablished relationship reports `HUE-M024` at the operation with the
declaration as a related span. Inspect `required`, `known`, `status` and
`contradiction` in JSON. A false comparison at a known concrete construction
is a violation. Missing scalar evidence is unproven. Check the actual branch
or improve the caller contract. An implementation cannot opt out by placing a
predicate on its own result.

Run `cargo test --test record_invariants --test persistent_cache`. The finite
model compares all pairs in 0 through 3 with a separate Rust order test.
Both Cranelift profiles check that the generic reader lowers to a load
without a guard, trap or call. The test does not prescribe an instruction
count.

