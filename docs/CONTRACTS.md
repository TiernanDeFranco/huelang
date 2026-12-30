# Proof functions and contracts

Hue checks contracts during verification. A failed or unproven obligation rejects the program. Successful proofs add no runtime checks. The verifier reasons about a function body under its declared requirements. Each checked call must establish those requirements before using the function's guarantees. External callers will need an explicit boundary that provides the same evidence.

```hue
use std::proof::InBounds;

fn pick(scores: &[i32], index: usize) -> i32
    req: [InBounds(scores, index)]
    ens: [result == scores[index]]
{
    scores[index]
}
```

Hue has three Boolean proof clauses: `req`, `ens` and `inv`. They are distinct from the optional effect contract, which describes resource and memory authority, and the optional structural `cost` clause.

### Canonical signature conventions

| Form | Meaning | Where it belongs |
| --- | --- | --- |
| `fn` / `@fn` | Allocation-free / may allocate (explicit at call with `@`). | Function declaration and corresponding invocation. |
| `req: [predicate]` | Caller must establish the input fact before invoking. | Function signature. |
| `ens: [predicate]` | Callee proves the observable fact on every normal return. | Function signature. |
| `effects: [effect]` | Permitted or declared external access, release, or native handle protocol; allocation permission comes from the function marker. These are not arbitrary Boolean expressions. | Reviewed trusted FFI and checked ordinary native-handle wrappers. |
| `cost: [Iterations <= n]` | A supported structural iteration bound, not a duration promise. | Function signature when requested. |
| `inv: [predicate]` | Fact true at each reached loop header/back edge. | Loop header. |
| `#[invariant(predicate)]` | Fact maintained by a record whenever it is exposed. | Record declaration. |

Ordinary Hue code does not need to list `Read` or `Write` for every operation. The compiler infers and audits the actual read/write/resource footprints and checks memory authority independently. Explicit effects are especially useful at a native boundary, where the implementation is outside the proof model, or in a checked native-handle adapter, where the body must remain within declared permissions. The current ordinary explicit effect syntax is deliberately limited to such adapters, rather than a requirement on every function.

For example, this is a real standard library native file adapter signature:

```hue
pub @fn read_into(file: ^mut (), out: &mut [u8]) -> Transfer
    ens: [result.bytes <= out.len()]
    effects: [BorrowHandle(file, hue_fs_close), Write(out)]
{
    let mut status:i32=0;
    let bytes=hue_fs_read@(file,out,&mut status);
    Transfer{bytes:bytes,status:status}
}
```

Here `file` names the opaque handle parameter and `hue_fs_close` names the actual trusted C closing function identifying its protocol. It is not a type or a separate object. `BorrowHandle` is not a language-wide Rust-style borrowing rule: it requires the supplied handle to be live and non-null, permits native use, and preserves the caller's ownership and closing obligation. The body cannot release or escape a borrowed handle. `Write(out)` is a permission, not a promise that every byte changes. A postcondition about a returned byte count is still separate. `@fn` also supplies the allocation permission to the effect frame; an explicit `Alloc` is redundant and accepted only for compatibility with existing `@fn` declarations. A plain `fn` cannot declare `Alloc`. Inline trusted C has no function marker of its own, so its own `Alloc` entry remains explicit and requires an enclosing `@fn`. Allocation permission does not promise successful allocation.

At a trusted C declaration, these effects describe the reviewed external implementation and remain visible as conditional evidence in the audit. At an ordinary Hue adapter, the compiler verifies the body's effects instead of trusting the declaration. A checked clause is erased rather than translated into a runtime assertion or ownership token. Use `#check` for a requested runtime guard; use `#trust` only for an explicit audited premise. See [inferred memory effects](WRITE_FRAMES.md), [native handles](FFI.md#callbacks-and-c-owned-handles) and [structural resource bounds](RESOURCE_BOUNDS.md).

Each element of `req`, `ens` or `inv` is a separate Boolean clause with its own source span. `req` reads call inputs. `ens` is checked on each normal return and can use `result`. `while`, `loop` and `for` support `inv` before the body. The checker proves the invariant on entry and at every reached back edge, including `continue` paths. An error returned as a value still reaches `ens`. Use a test on the result case and `implies` to state a case-specific fact. Runtime `for i in start..end` evaluates the `usize` endpoints once and iterates a half-open range. Its header binder is visible in `inv`, including at the final header. Safe queries over large, symbolic loops can exhaust the proof budget.

Clauses are processed in declaration order. Boolean and interval analysis can prove a later requirement from earlier ones. The `ValidCount(n)` predicate below also establishes `Positive(n)`. A caller must establish a clause before the verifier can reuse it. A failed clause supplies no new fact.

`hue lint --json` reports proven redundant requirements, checks with a single possible outcome, redundant upper-bound guards, local Copy self-assignments. A reported conditional keeps any observable evaluation when simplified. `hue lint --fix` can remove a redundant clause from an entry-file `req` list when the edit preserves comments and separators. Hue checks the candidate project in memory before replacing the source. Other lints give suggestions. See the [verified game example](../examples/verified_game/main.hue) for a callee guard that can disappear and a caller guard that remains necessary for unknown inputs.

For a runnable walkthrough of a caller proof, a return guarantee, and a runtime input guard, see [Contract calls](../examples/contract_calls.hue).

## Reusing an integer result

```hue
fn bump(a: i32) -> i32
    req: [a < 10]
    ens: [result == a + 1]
{
    a + 1
}

fn checked(i: i32) -> i32 {
    if i >= 10 { return 0; }
    let x = bump(i);
    #[assert(x == i + 1)];
    x
}
```

The guard establishes the requirement. The caller can prove the exact equality even when `i` is only known at runtime. A verified wrapper can pass the same guarantee on to its callers. The equality refers to the value passed in. Assigning to the variable later, even through an alias, gives it a new value.

This rule covers verified pure integer calls with a direct equality between the result and checked addition or subtraction of two integer arguments, or an integer argument and a positive literal. Either side can hold `result`. A bound like `result <= a + 1` alone cannot prove equality. A wrapper over a [trusted native import](../examples/huelib_contract/README.md) retains the foreign assumption.

### Carrying a cursor bound through a helper

The [cursor example](../examples/cursor_contracts/main.hue) checks a runtime slice once, then uses a verified helper's result as the index:

```hue
fn advance(cursor: usize, count: usize) -> usize
    req: [cursor <= 4096, count <= 4096]
    ens: [result == cursor + count]
{ cursor + count }

fn next_byte(data: &[u8], cursor: usize, count: usize) -> u8
    req: [cursor <= 4096, count <= 4096]
{
    if cursor + count < data.len() {
        let next = advance(cursor, count);
        return data[next];
    }
    0
}
```

The runtime guard is still needed. Hue carries its bound to the result of the verified helper or a wrapper with the same verified guarantee. The proof follows the evaluated inputs. Writing a new value through a reference can invalidate the match. A guard using `<=` still permits the one-past-the-end index.

The [runnable cursor checks](../tests/pass/cursor_guard_pairs.hue) cover three more cases.

- A guard on `count + cursor` also bounds `advance(cursor, count)`. Checked integer addition can exchange two inputs of the same type. Subtraction keeps its order. Each intermediate operation must fit its type, so Hue preserves the parentheses.
- On the true branch of a read-only, call-free `&&`, both comparisons ran. The bound can appear on either side. For example, `count > 0 && cursor + count < data.len()` bounds the index inside the branch. With `||`, a positive count alone could enter the branch.
- If two live results are proven equal, a guard on `checked + 1` also bounds `next + 1`. It gives no guarantee for `next + 2`. Each addition still needs its own overflow proof.

### Checking remaining space

For unsigned offsets, check the start before subtracting it from the limit.

```hue
fn read(data: &[u8], a: usize, b: usize) -> u8 {
    if a <= data.len() && b < data.len() - a { return data[a + b]; }
    0
}
```

Short-circuit evaluation makes the subtraction safe. Adding `a` to both sides of the strict comparison proves `a + b < data.len()`. The length fits `usize`, so the addition fits too. With `<=`, the sum can equal the length. That permits `data[a..a + b]`, including an empty window at the end, but an element read still needs `<`.

The [runnable example](../tests/pass/remaining_length.hue) also uses an early return, a local holding the remaining space, and helpers with verified equalities. A pure helper can return the available space with `ens: [result == data.len() - start]`. A helper returning `ens: [result == a + b]` can use the caller's stricter bound even if the helper only requires enough space for a slice. Keep the check on the same values and view. Assigning a new value through an alias may invalidate the match. The proof establishes no initialization or lifetime facts.

The checker tracks a bounded set of expressions. In a read-only `&&` guard, a call on the right can use the left guard and supply its checked result to the true branch. For a pure checked Hue helper, `result <= a + b` allows a caller to use a proven upper bound on the sum. It supplies no matching lower bound. See the [paired examples](REMAINING_SPACE_PROOFS.md#helper-calls).

### Reusing proven slice extents

Once the half-open endpoints are proved against the parent view, the
resulting subview length is also proved no greater than that parent's
length. This fact is scoped to the original value identities:

```hue
fn measure(data:&[u8],start:usize,end:usize)->usize
    req:[start<=end,end<=data.len()]
    ens:[result<=data.len()]
{
    let part=data[start..end];
    #[assert(part.len()<=data.len())];
    part.len()
}
```

Nested views can reuse the parent bound. A view's length says nothing
about an unrelated allocation, and a view may equal its parent length,
so a strict inequality is not inferred. Bind a transferred subview
length before a provider call if a later proof depends on it; the earlier
value must remain available to the verifier. `#assert` is erased from
native code. The buffered standard-stream adapters use this to remove
an otherwise redundant transfer-count runtime guard.

## Related proof facilities

On a struct, [`#invariant`](RECORD_INVARIANTS.md) states a property of
the record. It supports integer comparisons over fields, conjunctions and
checked expansion of concrete integer predicates. No loop is implied.

The `requires`, `ensures` and `invariant` forms are aliases, including their directive spellings. `result`, `old`, `implies`, quantified `for`, memory predicates, and ghost `#let` supply expressions or names for proofs. Named `contract` and `spec fn` declarations supply reusable proofs and observations. `#assert` requests a local proof.

`cost` checks a compiler resource bound using loop structure. Staging directives evaluate compile-time code. `effects` and a `#[trust(...)]` directive describe trusted foreign behavior. Async task invariants use `inv` and the `inv cancel` checkpoint. [Resource bounds](RESOURCE_BOUNDS.md) · [Foreign boundaries](FFI.md) · [Async checkpoints](ASYNC.md) · [Access audit](PERMISSIONS.md)

## Reusable predicates

For exact proof ranges, the checker can report a violating member. For symbolic ranges, it can prove the predicate under the bounds of an arbitrary member. This supports a checked range read when its index and element facts follow from those bounds. Loop induction currently proves a stable bound and exit counter equality for a narrow counted pattern. It cannot derive a quantified predicate over values written across an arbitrary loop. [Counted loops and quantified ranges](SYMBOLIC_LOOPS.md)

```hue
pub contract InBounds<T>(items: &[T], index: usize) {
    index < items.len()
}

contract Positive(n: i32) {
    n > 0
}

contract ValidCount(n: i32) {
    Positive(n) && n <= 99
}

fn accept(n: i32) req: [ValidCount(n)] {
    #[assert(n <= 99)];
}
```

Every contract declaration has a braced body. A predicate's final expression supplies its Boolean value. Contracts use ordinary module visibility and imports. Generic arguments are inferred from the supplied expressions in the supported Copy domain. Each declaration is type-checked, including unused definitions. The checker substitutes typed arguments into predicates and resolves names in the defining module. It verifies definedness after substitution and short-circuiting. An unused argument may be type-checked without a proof evaluation. Recursive predicates and excessive expansion are rejected.

`#assert` requests proof at its source position. The checker uses the facts available on each reachable path, including facts about runtime parameters such as `n`. `#expression` and `#{ ... }` evaluate supported code with concrete inputs. Proof functions and assertions are erased. Proof code can observe storage through verified reads. Mutable operations, foreign calls, and effectful helpers are rejected. Pass a view into a reusable specification when it needs to observe storage.

Predicates support unary `!`, short-circuiting `&&` and `||`, and bounded `for` quantifiers in proof contexts. Write `premise implies conclusion` for lazy implication. Conditions can call other visible predicates. Verification may fail when a valid condition needs reasoning outside the current analysis budget. [Inventory example](../examples/valid/inventory_contracts.hue)

```hue
contract AllPositive(items: &[i32; 3]) {
    for i in 0..items.len() { Positive(items[i]) }
}

fn check_sample() {
    let items = [1, 2, 3];
    #[assert(AllPositive(&items))];
}
```

## Specification values and named proofs

```hue
spec fn MaxCount() -> i32 = 99;

contract ValidCount(n: i32) {
    0 < n && n <= MaxCount()
}

contract CountCap(n: i32)
    req: [ValidCount(n)]
    ens: [n <= MaxCount()]
{
    #[assert(n <= MaxCount())];
}

fn accept(n: i32) -> i32
    req: [ValidCount(n)]
    ens: [result <= MaxCount()]
{
    #[assert(CountCap(n))];
    n
}
```

Use `spec fn` for pure values in a model and `contract` for Boolean predicates and named proofs. A named proof uses `req` and `ens` to state its obligations. A successful use proves the requirements for the supplied values and makes the verified guarantees available at that point. Compose named proofs with `OtherProof(value);` in a proof body or apply one in an ordinary function using `#[assert(OtherProof(value))];`. A named proof produces no value. Apply it as a standalone proof statement. Cycles, false guarantees and unproven requirements fail verification. See the [rejected proof](../examples/invalid/false_reusable_proof.hue).

`spec fn` calls belong in proof contexts. The current subset supports pure, acyclic expression bodies with integer, Boolean, or character results. Named proofs use concrete scalar or supported read-only reference parameters and declare at least one guarantee. Their bodies support assertions and named proof calls. Use an explicit `&*view` to pass a read-only reference when a binding holds a writable reference. Arguments and guarantees must be free of runtime calls and effects. A proof can reason about an argument without knowing its value at compile time. An ordinary staged call through `#expression` or `#{ ... }` needs concrete inputs. Concrete evaluation rejects a reached named proof application because those applications require completed symbolic verification.

The verifier checks named proofs in callee-first order. A failed or conditional proof supplies no postconditions. An application imports guarantees about the current arguments, which follow the ordinary invalidation rules when storage changes. Persistent proofs depend on expanded specification terms and the verified proof interface. A verified body edit that preserves the interface can keep callers' proof-cache hits.

## Pre-state

`old(x)` in `ens` captures a scalar input at entry. `old(*view)` captures the scalar pointee of a verified reference parameter. Write `old((*view).position.x)` to capture one scalar field through a verified reference. The verifier copies only the scalar projections used by the postcondition. Their values survive subsequent writes to the same fields. With a known write footprint for checked references, the verifier applies supported postcondition facts to the post-call state. It snapshots explicit `old` expressions before writes. Opaque writes and raw entries retain more limited postcondition reasoning.

### Slice element snapshots

Use `old(items[i])` in an ordinary Hue postcondition to name one initialized
value at function entry. For an integer return, `result == old(items[i])`
can express the relation directly. For generic Copy values, use
`CopiedFrom` without requiring runtime equality.

```hue
fn exchange<T: Copy>(items: &mut [T], a: usize, b: usize)
    req: [a < items.len(), b < items.len()]
    ens: [CopiedFrom(items[a], old(items[b])),
          CopiedFrom(items[b], old(items[a])),
          WritesOnly(items, a, b)]
{
    let left = items[a];
    let right = items[b];
    items[a] = right;
    items[b] = left;
}
```

Both sources are captured before either store. If the indices coincide,
the entry values coincide too. No special branch is needed. Replacing the
second store with `items[b] = items[a];` loses the first value. The
checker rejects that implementation with `HUE-M009`. Distinct symbolic
indices alone prove neither equality nor inequality of their values.

* Use a direct `&[T]` or `&mut [T]` parameter and a supported Copy payload.
  Index with a `usize` parameter, a literal or the same view's length
  minus a positive literal. Entry requirements must establish every
  snapshot's arithmetic, bounds and initialization, even inside a
  short-circuited clause. A fresh output has no entry elements.
* Name `result` or a direct slice element of the same type as the first
  operand. Ordinary access and alias rules apply, including full-range
  disjointness for two independent views when one is mutable.
  The relation concerns the typed value. It implies no byte comparison,
  padding guarantee, allocation identity or lifetime extension.
* A direct, independently verified clause can restore that specific cell
  or result after the call's inferred writes. A caller needs a known
  source and destination to recover a precise value. A disjunction or a
  conditional guarantee supplies no unconditional copy. Subsequent
  writes can invalidate live cells while saved entry values survive.
  Functions with unknown effects, raw entry points and foreign declarations
  cannot provide this transfer.
* The verifier tracks at most 64 current samples for this rule. Unknown
  offsets, unsupported value comparisons or exhausted tracking can leave
  the relation unproven. Add a [write limit](#slice-write-limits)
  when other elements must remain unchanged.

The snapshots and `CopiedFrom` have no native representation. See the
[generic helpers and fault controls](STANDARD_LIBRARY.md#fast-paths-and-their-tests).

### Initialized record fields

For a record with `#[invariant(Initialized(data, len))]`, name the field
through a direct reference parameter. Normal field visibility applies,
including in a separate impl. An entry read uses the entry length, even
when the body later shrinks the record. A destination is read at exit.
The [generic buffer methods](../examples/inline_buffer/ops.hue) use this
append contract.

```hue
fn push<T: Copy>(b: &mut Buffer<T>, value: T)
    req: [(*b).len < (*b).capacity]
    ens: [(*b).len == old((*b).len) + 1,
          WritesOnly((*b).data, old((*b).len)),
          CopiedFrom((*b).data[old((*b).len)], old(value))]
{
    (*b).data[(*b).len] = value;
    (*b).len += 1;
}
```

Here `old(value)` saves a direct Copy input. A generic value can be
recognized by its identity even without a runtime equality operator.
Two different inputs might have equal values. Their identities alone
cannot prove either equality or inequality.

* An ordinary write index must lie in the live entry range. The special
  coordinate `old((*b).len)` in a write limit or copy destination names
  the next slot of that same record. In a limit it requires spare physical
  space on entry, even if there are no writes. Changing the length never
  moves the limit. Only the [append pair](RECORD_INVARIANTS.md#initialized-inline-prefixes)
  can initialize that position. Reading it on entry still fails.
* The limit constrains the array. Length and capacity keep their own write
  effects and must satisfy their own invariants. The checker follows a
  write through a slice to the underlying array field and outer index.
* From a checked equality `new == old(x) + k` for a positive integer
  literal, the caller can retain `old(x) < new`. Addition also works with
  the operands reversed. For `new == old(x) - k` it retains
  `new < old(x)`. Reversing the equality makes no difference. This
  relates the saved values only. A later store needs its own proof.
  For example, `keep < (*b).len` before `b.push(item)` suffices for a
  subsequent `b.read(keep)`. The [generic caller test](../tests/inline_write_limits.rs)
  also checks the returned value and rejects selecting the new row.
* On removal the old last element fills the hole only if the hole is
  still live. Write `i >= (*b).len || CopiedFrom((*b).data[i], old((*b).data[(*b).len - 1]))`.
  A caller can recover that replacement when the guard uses a direct
  `usize` input or literal and the **exit** length proves the index live.
  On last-element removal no replacement is promised. An existing slice
  retains its own extent, so it can still observe a subsequent refill.
  Arbitrary disjunctions and destinations computed from a changed length
  do not provide this transfer.

The [paired store](../examples/paired_store/ops.hue) uses both
`WritesOnly((*self).entities.data, index)` and
`WritesOnly((*self).components.data, index)`. A limit describes one
specific column. The append coordinate for the second column must use
`old((*self).components.len)`, even when the type proves both lengths
equal. A retained slice still uses the backing column and physical index.
An exit proof can use a different column's length when it has independently
established the required order. Keep each copy's old source explicit.

Scalar tests can refine directly equal integer snapshots in either
direction. A false equality branch can also establish that its two
evaluated integer values differ. This fact gives no ordering. After a
write, a fresh value needs its own proof. See the four cases in
`Remapped` for how to specify the effect of removing a selected row.

### Preserving a live row across insertion

The [generic caller](../tests/fixtures/sparse_insert_generic.hue) starts
with a live key, its inverse and an arbitrary Copy component. It calls
`insert` with a different slot and proves the original association
unchanged without testing the result. The requested slot may lie outside
the table, be occupied or belong to a full store. The [executable caller](../tests/fixtures/std_stress_sparse_insert.hue)
obtains the same entry facts from a successful lookup.

The public method guarantees that each dense length never decreases.
Those guarantees keep the old index live. The verifier separately
checks that the only possible dense writes select each column's entry
length and the only sparse write selects the requested slot. No spare
capacity is required at the call. The append path still has to prove
space before writing. Explicit `WritesOnly` keeps its existing entry
requirements.

A boolean return by itself says nothing about writes. A store before
returning `false` counts just like one before returning `true`. Unknown
coordinates lose the inferred limits. Changing a slice offset can change
the backing coordinate even if the local index is unchanged. Later
alias writes can invalidate individual observations. The original public
proof uses distinct slots. A [separate method-body test](../tests/inline_prefix_cache.rs)
adds an arbitrary observed row to the original generic method. When
the requested inverse already selects that live row, the method must
return false and preserve both lengths, the inverse, key and component
for any requested generation. The extra input exists only in the test.
Reversing the occupancy comparison or overwriting a component before
refusal breaks that proof.

### Rejecting an occupied insertion

The [occupied caller](../tests/fixtures/sparse_occupied_generic.hue)
proves `result == false` and preserves the original lengths, inverse,
key and component for any requested generation in the same slot.
The [combined caller](../tests/fixtures/sparse_any_insert_generic.hue)
uses that fact for the same slot and the indexed write limits for
different slots. An arbitrary live association survives **any** insert
request. Only the observed mapping must be valid.

Two conditions justify the refusal. Every first parameter write
requires an in-range slot whose inverse is at least the entry dense
length. Every return without a parameter write is false. Consequently
a proven out-of-range slot or a current inverse strictly below the
dense length rules out both mutation and success. The latter uses the
exact selector. A lower bound on the inverse alone is insufficient.
The converse does not follow. For example, a vacant slot can still
belong to a full store.

### Entry fields as slot indices

Use `old(rows[i].slot)` for a single visible field of a flat Copy record
of integers. Put the projection inside `old`. For example,
`CopiedFrom(result, old(rows[i].slot))` can describe the slot returned by
a function that replaces the row. The entry read uses the usual bounds
and initialization rules, including the offset of a slice view.

For an initialized inline array a write limit can use a `usize` field
from another initialized row under the same reference parameter. In
[remove_at](../examples/sparse_store/ops.hue) the permitted writes are

```hue
WritesOnly((*self).sparse.data, old((*self).entities.data[index].slot),
           old((*self).entities.data[(*self).entities.len - 1].slot))
```

Prove that both rows are live and both slots are within the sparse
length at entry. Replacing a key or shrinking a column cannot change the
allowed positions. A read of the replacement key, another owner, a
return value or an arbitrary computed row cannot supply that snapshot.

When removing the last row the two positions coincide. Otherwise the
caller must establish that the slots differ. The method clears the old
victim slot and promises a repair only if the selected row remains live.
The caller can recover a direct equality of the form
`(*p).sparse.data[old((*p).entities.data[i].slot)] == 4` with a `usize`
literal or input on the right. For a clause guarded by
`i >= (*p).entities.len || ...` it must first prove the strict opposite
using the exit length. The guard cannot be skipped on last-row removal.

The [caller test](../tests/fixtures/std_stress_sparse_survival.hue)
starts from a successful lookup and protects an unrelated row, its
component and its inverse slot. Each coordinate needs its own separation
proof. [Negative tests](../tests/entry_fields.rs) remove one fact at a
time, substitute the wrong value or change the backing. A successful
pointwise proof makes no claim about keys that have never been observed.

### Preserving a key across removal

Start with an arbitrary live association. The dense key at `watch` must
match both fields of `keep`, and the sparse entry for `keep.slot` must
equal `watch`. The requested slot differs from `keep.slot`. No ordering
between the victim and the observed row is required.

The [generic proof test](../tests/inline_prefix_cache.rs) adds those
inputs and requirements to the [actual method](../examples/sparse_store/ops.hue)
in a temporary project. It retains the body and length guarantees. It
proves these additional exit conditions even when removal returns `None`.

```hue
(*self).sparse.data[keep.slot] < (*self).entities.len,
(*self).entities.data[(*self).sparse.data[keep.slot]] == keep,
CopiedFrom((*self).components.data[(*self).sparse.data[keep.slot]],
           old((*self).components.data[watch]))
```

The two proofs cover every possible live `watch`. A row below the old
last row keeps its index. A key in the last row moves to an earlier
row on success and stays put on refusal. The indexed method separately
proves the repair at the victim's index. An additional proof binds
`victim` to the requested slot's entry value when the slot is in range.
On success it proves `(*self).sparse.data[keep.slot] == victim` for
the surviving tail, even without assuming the request will succeed.
A stale tail that points to
another live association would invalidate the first case. Check the
tail's inverse before moving it. A last-row deletion needs no such move.

A stale generation can also name the **same slot** as a live key.
Bind the sparse entry to a live `watch`, match the dense slot and
require a different generation. A successful lookup would have to
return `watch` and find a different key at that very row. This rules
out success. The [refusal test](../tests/inline_prefix_cache.rs)
proves `None`, unchanged dense length, the exact inverse and both
entry values at `watch`. A one-sided bound on the inverse is insufficient.

The destination of `CopiedFrom` can use an inverse lookup through
another initialized array of the same reference parameter. Use a
`usize` field of a Copy input as the slot. Both reads must be in the
live prefixes **at exit**. The caller cannot import this copy using
the old sparse entry. These proof inputs exist only in the test.
The public method takes no observer arguments and its normal summary
does not export a universally quantified map invariant.

### Observing a stationary key after success

The [stationary caller](../tests/fixtures/std_stress_sparse_stationary.hue)
uses the unmodified public method. Start with a successful lookup of
`keep`. Prove that its slot differs from the request and its row is
strictly below the entry tail. On success the caller proves the original
row remains live, the inverse still selects it and its full generational
key and component are unchanged. No second lookup of the victim is needed.

The [generic caller](../tests/fixtures/sparse_stationary_generic.hue)
starts with the same association in its requirements. It uses
`CopiedFrom` to prove the exact entry component survives either result
for `T: Copy`, without comparing two values of `T`. The proof harness
names an observer. The public method signature is unchanged.

The argument uses two different observations. A dense write targets a
row whose entry key has the requested slot, or the old last row. Neither
can be the observed row. A sparse write targets the requested slot or
a slot whose old inverse equals the old last row. The observed inverse
points strictly below it. The tail inverse check inside `remove` is
essential. Comparing only the moving and removed slots leaves a third
live slot vulnerable to a stale tail.

This reasoning only preserves cells with evidence excluding every
possible write. A moving key needs a separate proof about the **new**
coordinate.

### Observing a moving tail

The [moving caller](../tests/fixtures/std_stress_sparse_moving.hue)
establishes that a live key occupies the last row. Read the requested
slot's inverse before calling `remove`. If it selects an earlier row
and the call succeeds, that row holds the observed key and its original
component. The observed slot now points to that exact row. An earlier
index alone says nothing about the requested generation, so the proof
still needs the success branch.

The [generic caller](../tests/fixtures/sparse_moving_generic.hue) states
the result with `CopiedFrom` at the **exit** inverse. The source is the
component at the **entry** tail. This works for any Copy payload. If
removal is refused the same inverse still points to the old tail.
The public method takes only the receiver and requested key.

The caller needs observations of the selector and the source before
the update. Prove the destination remains live from the helper's
exit-length guard and the public length contract. A subsequent write,
including through an alias before testing the option, can invalidate
the evidence. No general heap or whole-map invariant follows.

The [combined proof](../tests/fixtures/sparse_survivor_generic.hue)
uses one call for both positions. It assumes a live observed key and
a requested slot pointing to a different live row. The requested
generation need not match. On success only the entry tail moves to
the victim row. On refusal the old inverse is unchanged. In all cases
the exit inverse selects the original key and component. This is a
per-association theorem. It does not assume every sparse entry is valid.

### Observing a refused update

The [public caller](../tests/fixtures/std_stress_sparse_refusal.hue)
looks up any live key and saves its component before calling
`p.remove(key)`. If the result is `None`, it proves that both lengths
are unchanged and reads the same inverse, dense key and component.
The observed key may even occupy the requested slot. On success the
caller proves that both lengths decreased. Without separation a removal can
move the tail, so the old row cannot be reused in general.

Two independent facts support this proof. The checked postconditions
relate the lengths to their entry values. The verifier also establishes
that no parameter write can reach a refusal. Even a temporary write on
that path loses this second guarantee. A copy of the returned option
carries the same evidence. An unrelated option cannot unlock it.
Intervening writes through an alias invalidate the affected observations.
Each new read still requires permission, bounds and initialization.

### Proving refusal before testing the result

The [stale caller](../tests/fixtures/std_stress_sparse_stale.hue) looks
up a live key, requests removal at the same slot with a different
generation and proves `removed == None` directly. It can still use the
original inverse, key and component. The [generic contract](../tests/fixtures/sparse_stale_generic.hue)
shows the entry facts needed for an opaque Copy component.

This works when every successful update requires a live slot, a live
row selected by that slot and equality of the whole stored key with
the request. Disprove any one requirement to establish refusal. For
example, a slot equal to the sparse length is already outside. A row
equal to the dense length also suffices if the exact inverse is known.
An upper bound on the inverse alone cannot identify the occupant.
Matching the key alone cannot prove success because a later tail check
can fail. Preservation also requires the independent write-free refusal
proof. The operation still executes and checks its ordinary inputs.

### Preserving any unrelated live association

The [generic caller](../tests/fixtures/sparse_unrelated_generic.hue)
requires one live association and a request differing in slot **or**
generation. It imposes no bounds or validity precondition on the
requested mapping. The cases above also cover an inverse for a
different slot pointing at the observed row. That row holds the
observed key, so it cannot match the requested slot.

Each path calls the ordinary public method once. For a possible move,
the proof follows the new inverse to the same full key and the entry
component using `CopiedFrom`. On refusal or for a non-tail survivor the
inverse itself stays fixed. The case splits are in a test caller.
Production removal takes no witness or extra argument. The proof
concerns one arbitrary live association in this bounded store. It
does not establish generation freshness or repair other invalid entries.

### Guarded integer postconditions

A checked integer expression can reappear in an equality nested under
`&&` or `||`. For example, [next_generation](../std/src/collections/sparse.hue)
proves `result == None || result.inner() == last + 1`. The terminal
input returns None before incrementing. The guard short-circuits the
payload access and the addition in the contract. The verifier tracks
typed arithmetic on the evaluated inputs. Rebinding an input or writing
through an alias does not change an earlier result to match the new input.
Each evaluated operation still needs a representability proof.

### Exact arithmetic in a present option

A checked Hue helper with immutable inputs and no memory effects can
export `result == None || result.inner() == x + 1`. The caller can use
the equality once that result is present. For example, the [generation
driver](../tests/fixtures/std_stress_generations.hue) and [reuse model](../tests/fixtures/std_stress_sparse_store.hue)
check both exact advancement and strict increase.

```hue
let issued = next_generation(last);
if issued == None { return false; }
let generation = issued.inner();
#[assert(generation == last + 1)];
```

For a positive constant offset in `x + k` or `x - k`, the verified
present result establishes that the original operation fits. A copy
of the option carries the same evidence across a branch. An unrelated
option cannot activate it. Nothing is inferred from this equality on
the absent path. An alias write leaves facts about the captured input
intact but the new value needs a separate proof.

The supported form is a direct payload equality on either side of
`==`, guarded by absence of the same result. Addition and subtraction
use the existing typed identities of evaluated integer arguments,
immutable view lengths and positive literal offsets. A two-input
expression still needs its own representability proof at the caller.
A weaker order guarantee or an extra alternative in the guard does
not establish equality. Reuse can lose precision if the caller no
longer retains an operand or the arithmetic budget is exhausted.

### Advancing a stored generation

[`advance_generation`](../std/src/collections/sparse.hue) takes a mutable
slice of initialized u32 counters, an in-bounds slot and the retired
generation. Its contracts cover all three cases.

| Entry cell | Result | Exit cell |
| --- | --- | --- |
| Different from expected | None | Entry value |
| Equal to expected at the u32 maximum | None | Entry value |
| Equal to expected below the maximum | Some(expected + 1) | Returned value |

`WritesOnly` limits writes to the selected slot on every path. A caller
can use `CopiedFrom` to prove preservation of a different cell as in the
helper's documentation test. The two refusal paths return before the
store. Their value guarantees alone would also admit writing the selected
cell and restoring it.

The [symbolic replay caller](../tests/fixtures/sparse_replay.hue)
uses three separate guarantees of this helper.

* `result == None || g[i] == result.inner()` ties the written integer
  cell to the returned payload on success. The observation waits for
  presence of this particular option, including a copy of it.
* `result == None || old(g[i]) == expected` rules out success when an
  entry sample proves a mismatch. A successful advance gave a value
  strictly greater than the retired generation. Repeating the request
  must therefore return None. All possible writes still take effect
  in the verifier's model.
* `result != None || g[i] == old(g[i])` permits recovery of the sampled
  entry cell on refusal. Without this clause a refused call could have
  overwritten the counter.

These rules consume checked postconditions of Hue calls with a known
write footprint, immutable parameter bindings and integer option results.
The stored value rule uses an initialized ordinary mutable slice, an
already bounded parameter or literal index, and a known absolute cell.
A window with a constant offset and index works. A nonzero offset plus a
symbolic index can lose identity. The caller retains at most one stored
and one restored sample per call. No additional read permission follows.
An intervening write through an alias can invalidate a pending observation
before the option is inspected. A disjunction with a different guard
cannot establish the same fact.

The [reuse driver](../tests/fixtures/std_stress_sparse_store.hue) checks
the stored value before and after replay. Its slot model and the
independent fault tests complement the symbolic proof. Callers must still
keep the same issuing table, serialize access and prevent rollback.

### Successful lookups

An `Option<usize>` can convey a row and the value found there. In
[`std::collections::sparse::lookup`](../std/src/collections/sparse.hue)
the two directions of a successful match are separate guarantees.

```hue
ens: [result == None || result.inner() < dense.len(),
      result == None || dense[result.inner()] == wanted,
      result == None || wanted.slot < sparse.len(),
      result == None || sparse[wanted.slot] == result.inner()]
```

The callee proves each bound and equality on every present return.
An absent return promises nothing about the contents or the existence
of a matching key elsewhere. The example checks exactly one candidate.
A caller can use these facts after ruling out `None`, including through
a copy of the option. The equivalent `result != None implies ...`
form also works. An extra disjunct such as `skip` weakens the contract
and prevents this transfer.

* Use a direct, read-only Hue call with no allocation, static effects or
  writes. Supply a zero-based slice over ordinary array storage or an
  initialized inline prefix. The checker can also identify the backing
  of a direct inline array field through a read-only parameter.
* Match the selected element against a direct integer or flat Copy
  record input with integer fields. For the inverse relation use a
  direct `usize` input or its field on a key record. Use the indexed
  expression on the left of the equality. The checker retains up to
  eight such clauses within its shared budget of 64 sampled cells.
* The key, slot and extent come from the call. Changing a local key
  cannot change a past match. An intervening write to the backing,
  including via a helper or alias, can discard the pending fact.
  A new read always needs current permission, bounds and initialization.
  Nonzero views do not export a relative index as a physical coordinate.

See [positive and negative cases](../tests/lookup_witness.rs) and the
[sparse store](../examples/sparse_store/). These guarantees concern one
lookup. A total inverse map, uniqueness and lifetime across generation
wrap require separate arguments.

### Slice write limits

`WritesOnly(items, i)` allows zero or more writes to position `i`.
`WritesOnly(items, i, j)` allows either entry position, including when
they coincide. Both forms constrain **every write**. Saving an unrelated
row, overwriting it and restoring it violates the contract. Returning
early without a write is valid. Multiple clauses must all hold.

```hue
fn set<T: Copy>(items: &mut [T], i: usize, value: T)
    req: [i < items.len()]
    ens: [WritesOnly(items, i)]
{
    items[i] = value;
}

fn update<T: Copy>(items: &mut [T], keep: usize, i: usize, value: T)
    req: [keep < i, i < items.len()]
    ens: [WritesOnly(items, i), CopiedFrom(items[keep], old(items[keep]))]
{
    set(items, i, value);
}
```

Weakening `keep < i` to `keep <= i` permits the update to hit the
saved row. The last clause becomes unproven. A write limit alone makes
no claim about the value at a listed position. Add a separate value
guarantee when a caller needs one.

* Use a standalone `ens` clause on an ordinary Hue function with a direct
  initialized `&mut [T]` parameter or [initialized record field](#initialized-record-fields)
  and a supported Copy element. For slices, index
  with one or two `usize` parameters or nonnegative literals. The checker
  proves every index in bounds at entry even for an empty body. Reassigning
  a parameter leaves the limit at its entry value.
* The checker follows aliases and maps subslices to backing coordinates.
  Local storage is separate. A second mutable slice needs a full-range
  `Disjoint` proof. Unresolved targets and possible external aliases,
  including mutable statics, fail conservatively. Recheck the store or
  forwarded call at `HUE-M009` and the related declaration. A missing
  entry bound reports `HUE-M001`.
* Only independently verified effects can narrow a direct call. A helper
  with an imprecise summary may need its own clause. Conditional guarantees,
  raw and foreign interfaces, and arbitrary proof expressions cannot narrow
  writes this way. There is no runtime tracking or added access permission.
  See [write footprints](WRITE_FRAMES.md) and [regressions](../tests/slice_writes.rs).

## Trait models

A trait can declare a pure model method with `spec fn` and a shared predicate with `contract`. The supported model methods take only `&self`. An empty trait contract block, such as `contract Valid(&self) {}`, delegates the predicate to each implementation. A Boolean tail in the trait body defines a sealed default. The checker substitutes the selected model into call requirements and verifies inherited guarantees on the implementation. The stack example proves the exact subtraction in its return guarantee. Hue can reuse the identity of matching checked integer expressions with unchanged operands within a block and across supported cursor guards. General algebraic equivalence, abstract generic dispatch over model contracts and trait-associated named proofs remain unsupported. See the [stack model example](../examples/valid/trait_models.hue).

## Ghost bindings

```hue
fn main() -> i32 {
    let scores = [4, 7];
    #[assert({
        let first = scores[0];
        let second = scores[1];
        first <= second
    })];
    scores[1]
}
```

A proof block contains initialized, immutable `let` bindings followed by a Boolean expression. The verifier checks each initializer once, including unused ones, and keeps its scalar value available to later bindings and the final condition. A binding has lexical scope, no addressable storage, and no generated runtime instructions.

Use a block expression in clause lists, such as `ens: [{ let before = old((*view).hp); (*view).hp == before }]`. The same initialized, immutable bindings are available directly in predicate bodies. Proof blocks can read live storage through verified accesses. For modular narrowing outside a block, express the fact as a plain predicate that the current checker can reuse. Trait contract refinement of ghost blocks remains future work.

## Memory predicates

| Form | Evidence |
| --- | --- |
| `Allocated(p)` | A live tracked storage instance, including stack storage |
| `Aligned(p)` | Live typed provenance sufficient for the pointee alignment |
| `Readable(p, n)` | An initialized readable prefix of `n` typed elements |
| `Writable(p, n)` | A prefix of `n` elements in live typed storage with write permission, regardless of initialization |
| `Initialized(p, n)` | The prefix lies in initialized storage |
| `Uninitialized(p, n)` | The prefix lies in live, uninitialized storage. Raw `init` initializes a whole object. A [checked output slice](SYMBOLIC_LOOPS.md#initializing-a-fresh-prefix) can also initialize a runtime-sized prefix. |
| `SamePlace(p, q)` | Safe references to the same live, sized, typed place with the same exact projection |
| `SameInstance(p, q)` | Same place and both references still identify the current object there |
| `CopiedFrom(value, old(items[i]))` | Same typed Copy value as one [entry element](#slice-element-snapshots) |
| `WritesOnly(items, i)`, `WritesOnly(items, i, j)` | [Only the named entry positions may be written](#slice-write-limits) |
| `Disjoint(p, n, q, m)` | The two typed prefixes do not overlap |
| `Disjoint(p, i, n, q, j, m)` | The two element ranges starting at `i` and `j` do not overlap |

Use the [instance example](../examples/memory_relationships/README.md#does-this-state-belong-to-this-instance) for checked aliasing. A direct requirement can tie one of two supported Copy references to the other or to a fixed record field path through it. At most one can be writable. A single-object `!Disjoint` requirement also establishes storage identity for matching nonempty whole objects with unit counts. General overlap supplies no such evidence.

These built-ins consult the current checker state. An invalidated address loses its liveness facts. A raw address without verified provenance gives no access evidence. An incoming pair of references may alias even if the checker uses separate abstract roots for them. Predicate definitions and declared requirements cannot create or broaden access permission. Actual reads and writes still have to pass the memory checker. No extra traits or runtime checks provide these facts.

Use `^mut T` when a raw handle is writable. `init(p, value)` requires write permission and uninitialized storage for the whole typed object. For a scalar or record, the corresponding predicates are `Writable(p, 1)` and `Uninitialized(p, 1)`. A successful initialization establishes `Initialized(p, 1)` for every alias to that object. Raw pointer offsets, general partial initialization and copying between a pair of externally supplied raw regions still need additional proof rules. Libraries can compose these primitives over known provenance and the supported ordinary reference and slice interfaces.

```hue
struct Player { hp: i32, max_hp: i32 }

contract ValidPlayer(player: &Player) {
    (*player).hp <= (*player).max_hp
}

fn initialize(address: ^mut Player, value: Player)
    req: [Writable(address, 1), Uninitialized(address, 1)]
    ens: [Initialized(address, 1)]
{
    init(address, value);
}

fn check_player() {
    let mut player: Player;
    let address = ^mut player;
    initialize(address, Player { hp: 9, max_hp: 10 });
    let view = address.as_ref();
    #[assert(Readable(view, 1))];
}
```

The initializer guarantees initialized storage. To use a field value across this boundary, establish the relevant value fact separately. The same language accepts `ValidPlayer(&player)` directly when the caller initializes `player` with a known value.

## Read a failure and repair it

The unchecked lookup below reads beyond what its interface establishes.

```hue
fn pick(scores: &[i32], index: usize) -> i32 {
    scores[index]
}
```

`hue verify --json` reports `HUE-M001` with `UNPROVEN`, the read span, known bounds and the missing `index < scores.len()` proof. Prove it with a guard before reading, or declare an `InBounds` requirement and prove that condition at each call. An exact out-of-bounds index instead gives a `VIOLATION`. FFI and allocator assumptions remain visible in reports.

The [proof-driven example](../examples/proof_driven/main.hue) imports std predicates and a local module, checks the call and returns a score. The second module also verifies a range-loop invariant. The [specification and named proof example](../examples/valid/spec_contracts.hue) combines specification values, a reusable proof, ordinary function contracts, and staged constants. Run `hue verify examples/valid/spec_contracts.hue --json` and `hue doc std/src/lib.hue --test`.
