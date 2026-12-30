# Counted loops and quantified ranges

[`examples/symbolic_loop/main.hue`](../examples/symbolic_loop/main.hue) fills an initialized slice whose length is known only at runtime. The checker proves the indexed write and checked integer increment, and verifies that the return value equals the slice length.

The induction rule matches a single guarded `while` block with a local `usize` counter, an exact initial counter value at or below the bound, and a final `counter += 1`. The guard must compare the counter with an immutable `usize` local or the length of an integer or f32 slice. The body may have pure assertions and one direct assignment to the same whole initialized slice at the counter index. The equivalent store through the checked element binding of a mutable slice `for` loop also qualifies. Calls, resizing, and changes to the bound fall outside this rule. Existing finite verification handles small exact loops and other shapes when their abstract states fit the exploration budget.

For entry value `start` and stable `limit`, the checker abstracts the header to `start <= counter <= limit` and discards reads of elements the loop may overwrite. It checks any supported `inv: [counter <= limit]` at entry. Assuming the true guard for an arbitrary iteration gives `counter < limit`, which proves the index and implies `counter + 1 <= limit`. The checker verifies the body and arithmetic through its normal transfer rules and checks the invariant again on the successor. The false guard gives `limit <= counter`, establishing exact equality on exit. The executable retains the ordinary loop and runtime guard. This proof needs a fixed number of abstract states independent of the runtime length.

A completed, allocation-free writable integer-slice callee with known effects and no deallocation can publish a verified comparison between its `usize` result and the slice length. The caller can reuse it even when the call invalidates the elements. The supported guarantees compare the result directly with the written view's `len()` using `==`, `<`, `<=`, `>` or `>=`. A call can leave the extent known while making facts about overwritten element values unproven.

In a proof-context `for i in start..end { condition }`, the checker tests one fresh, arbitrary member under `start <= i` and `i < end` when the endpoints are symbolic. The member has its own local scope and every memory access in the predicate still requires verification. Valid examples include `for i in 0..values.len() { values[i] <= 255 }` over initialized `u8` elements. Empty ranges hold vacuously. Finite exact ranges still enumerate members to retain concrete counterexamples. Both methods share a budget of 256 instances across nested quantifiers. An unresolved symbolic predicate reports `HUE-M092`; insufficient evidence about a predicate access reports that access's normal diagnostic.

## Moving initialized ranges

The [generic range helpers](../std/src/clone.hue) use ordinary typed
element assignments. A forward loop can write through a checked window of
an initialized slice parameter. Its length and offset are fixed at view
creation. Reads through another window may alias that storage. The summary
forgets saved element reads, instance identities and dependent text views
across the entire backing array, including parts outside the destination.

The reverse rule recognizes this exact body on initialized Copy storage.

```hue
let mut i = dst.len();
while i > 0 inv: [i <= dst.len()] {
    i -= 1;
    dst[i] = src[i];
}
```

The incoming `usize` can be symbolic. Establish its upper bound before
entry. The guard rules out underflow, so the checked decrement establishes
`i < dst.len()`. The checker still proves the source read, permissions,
store and back edge, and obtains `i == 0` on exit. The runtime guard stays.
A different step, write before decrement, additional effect or omitted
invariant cannot use this rule. Reverse iteration never establishes a fresh
initialized prefix. Neither direction proves a relation between the final
elements and a snapshot of the original slice. The
[range regression](../tests/fixtures/std_stress_ranges.hue) checks that
behavior against a separate snapshot.

## Initializing a fresh prefix

The [output-slice example](../examples/initialized_prefix/main.hue) uses a
[separately checked producer](../examples/initialized_prefix/sequence/lib.hue).
Run `hue verify examples/initialized_prefix` or `hue run examples/initialized_prefix`.
The producer receives exactly the portion it must initialize.

```hue
pub fn indices(dst: &mut [usize]) -> usize
    req: [Writable(dst, dst.len()), Uninitialized(dst, dst.len())]
    ens: [result == dst.len(), Initialized(dst, result)]
{
    let mut i: usize = 0;
    while i < dst.len() inv: [i <= dst.len()] {
        dst[i] = i;
        i += 1;
    }
    i
}
```

At a call site that has proved `n <= 512`:

```hue
let mut buffer: [usize; 512];
let written = indices(buffer[0..n]);
let ready: &[usize] = buffer[0..written];
#[assert(written == n)];
#[assert(Initialized(ready, written))];
```

The destination expression is special only as a direct argument to a verified
output function. It does not create a readable reference to unwritten storage.
The checker establishes the empty prefix at entry. On every iteration it
checks that the store writes slot `i` and that the next counter is `i + 1`.
At loop exit that frontier is exactly the view length, including when it is
zero. The checker separately verifies the returned count. The write footprint
is inferred. Neither the proof nor the output declaration inserts a clearing
pass, a verification loop or a runtime initialization bitmap.

A normal source dependency can pass the resulting slice to an ordinary
consumer. The original array still has capacity 512; only indices proven
below the initialized count and views proven inside that count can be used.
Reading `buffer[written]`, widening the slice without evidence or passing
`&buffer` as a whole when full initialization is not proved is rejected.
A changed count variable does not change the original initialized extent.
A later write through an alias can invalidate facts about the element value,
but it cannot silently extend the initialized prefix.

This rule is deliberately narrow. The actual argument is a direct
`buffer[0..n]` on a fresh, mutable, uninitialized local fixed array of integers.
The ordinary non-generic, non-allocating Hue function has one mutable integer
slice, optionally scalar integers and one read-only integer slice, and the full-view
`Uninitialized` requirement above (`Writable` is optional). A unit-returning
version can use `ens: [Initialized(dst, dst.len())]`. A count-returning version
must establish equality with the complete view length. The straight loop
writes one integer expression of the index, scalar inputs, literals or
`src[i]` to `dst[i]` before incrementing. The supported loop does not read
the destination, make calls, branch around a write or return early.

The [copy example](../examples/memory_relationships/copy_prefix.hue) uses
two independent obligations:

```hue
req: [dst.len() <= src.len()]
req: [Disjoint(src, src.len(), dst, dst.len())]
```

The read-only slice must have separate live backing from the fresh local
output. The call checks full-view separation; the loop checks the actual
source read under `i < dst.len()`. Separation does not prove bounds, and
neither check establishes that arbitrary arithmetic on `src[i]` fits.
The guarantee covers initialization and count, not element equality.

Use an ordinary initialized slice for an update. A producer deciding to
stop short, arbitrary sparse writes, overlapping in-place copies and
quantified claims about the values written remain outside this rule.
A foreign library header does not establish this proof.

## Other loop forms and regression tests

For a read-only slice of borrowed trait descriptors, counted induction also admits a read-only method invocation with read-only scalar arguments. It checks an arbitrary iteration's index and receiver validity. Both a direct integer index and the binder from `for item in items` can select the descriptor. General calls, writes and edits to the loop's bound fall outside this rule. [Trait collection rules](TRAIT_COLLECTIONS.md)

Run `hue verify examples/symbolic_loop/main.hue --json --timings --repeat 32` to inspect cold and warm proofs. The [regressions](../tests/symbolic_induction.rs) compare clean and cached diagnostics, retain the caller proof across an edit with identical guarantees and effects, reject a stale element assertion and an out-of-bounds edit, and check equivalent generated C, Cranelift IR and object bytes after stripping the proof clauses. The native matrix runs both Windows backend profiles when the packaged toolchain is available.
