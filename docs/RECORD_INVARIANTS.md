# Scalar record invariants

```hue
contract Fits(used: usize, limit: usize) { used <= limit }

#invariant[Fits(len, capacity)]
#invariant[capacity <= 4]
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

A lemma's conclusion, arbitrary code, staged evaluation, a memory predicate
or a quantifier cannot inject a fact here. These have their own rules in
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
