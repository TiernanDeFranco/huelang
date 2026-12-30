# Trait values and collections

`&Shape` is a read-only existential reference. It carries a borrow of one concrete value and the implementation selected by the module constructing the reference. An expected type of `&Shape` lets `&circle` acquire the descriptor. That selection follows the descriptor through copies, indexing and calls. A consumer's `use impl` does not change it.

```hue
let circle = Circle { radius: 4 };
let rectangle = Rectangle { width: 3, height: 6 };
let shapes: [&Shape; 2] = [&circle, &rectangle];
let result = score_erased(&shapes, 1);
```

For a homogeneous batch, ordinary `[Circle; N]` storage remains contiguous and `&[T]` in a supported trait-bounded function uses the chosen concrete implementation. A generic call infers the receiver type from the first slice argument, including a borrowed fixed array. The existing `use impl` rules apply at that call. [Checked example with both forms](../examples/trait_collections/main.hue)

## Dispatch and verification

The current existential interface admits nongeneric traits with safe, allocation-free methods. A method has a read-only `&Self` receiver, integer, bool or char arguments and a scalar or unit return. A dynamic caller can prove requirements over explicit arguments and reuse guarantees over those arguments and `result` using the checker's scalar facts. Supported clauses combine scalar values and comparisons using `!`, `&&` and `||`. Receiver-dependent or arithmetic requirements and floating-point methods are outside this subset. Other postconditions still constrain the implementation. The verifier accepts a witness only after checking its actual signature and completed proof. Unknown read footprints, external writes, trusted external effects, allocation and unproven guarantees disqualify it. Implementations prove inherited postconditions with the ordinary contract checker and must satisfy the interface without extra caller obligations.

The checker proves receiver validity after evaluating the explicit call arguments. An argument expression can otherwise invalidate an already evaluated receiver. The descriptor has no destruction responsibility and does not extend the referent's lifetime. A local dynamic index keeps the possible receiver origins selected by the proved range. It must prove each possible access is valid. That analysis is bounded to 64 distinct origins. An erased call boundary checks its actual referents before a callee uses abstract call-scoped provenance. Returns and embedding beyond the supported local arrays are gated. Mutable and raw trait references and trait values at the C ABI are gated.

Concrete receivers are Copy records, integers, booleans, or characters with supported native layouts. An ordinary sequential write through another alias is visible through a still-live descriptor. Copying a local initialized descriptor array retains its tracked origins. Keep a collection passed through an abstract parameter borrowed when the checker cannot recover individual origins from a by-value array copy.

Dispatch charges a read of the receiver. `Read(items)` on an erased slice covers reads through its input descriptors. At a concrete call boundary against a closed frame the caller must have permission for the possible referents. Call boundaries conservatively validate and charge those reads even when a particular execution selects only one descriptor. Bounds checks, permission checks and contract evidence remain compile-time work. Read-only traversal of an unknown-length borrowed trait slice can use the checker’s counted-loop rule when the body only dispatches with scalar read-only arguments. [Loop proof rules](SYMBOLIC_LOOPS.md)

## Native storage

Both x64 native backends store descriptors contiguously. Each descriptor occupies 16 bytes at alignment eight. One word holds the concrete data address and the other selects an immutable witness table. The C backend uses typed erased-receiver adapters. Cranelift uses relocated native method pointers. Borrowing emits no object allocation, reference count, lifetime check or extra bounds check for a proved access.

Immediate packs, supported same-block immutable references and immediate borrows of known local owners lower to direct calls. A call such as `measure_any(&circle)` can also dispatch directly when its verified callee only forwards the receiver and scalar arguments to the trait method. This can traverse up to eight forwarding calls. The rewrite preserves operand order and evaluation count, including side effects in argument expressions. The target is the implementation captured at erasure. A call whose witness remains unknown uses table dispatch. Ordinary traversal preserves array order. [Forwarding example](../examples/trait_forwarding/main.hue) · [Borrowed native evidence](../examples/borrowed_shapes/README.md)

## Inline trait values

A bare trait name denotes a move-only inline value. A concrete initializer in an expected trait position captures the scoped implementation and initializes the inline payload. This conversion uses no heap allocation. Read the value with `&shape` or call a read-only trait method directly on the stored value.

```hue
let shape: Shape = Circle { radius: 4 };
let moved = shape;
let value = moved.score();
```

Erasure accepts supported Copy payloads with size and alignment up to 16 bytes. Native x64 uses a 32-byte slot at 16-byte alignment. C stores the payload in a typed union and Cranelift stores the concrete value at the start of the slot. The witness sits at byte 16. The representation is private to Hue. A move ends the old inline storage identity and invalidates its borrows. Plain functions can take and return an inline trait value by move. Crossing the function boundary preserves the captured witness. Local fixed arrays `[Shape; N]` also store these values inline and support ordered iteration without allocating. [By-value and fixed-array example](../examples/inline_trait_api/main.hue)

After collecting the native program, Hue also emits direct calls where every reachable packing operation for the trait selects the same implementation. Competing scoped selections prevent this rewrite even when they concern the same concrete type. This optimization preserves logical iteration order.

## Local heap owners

A local `@Shape` owns one existing concrete hosted allocation. Converting a supported `@T` moves the owner and captures the same scoped witness used by `&Shape`. The conversion preserves the data address and performs no allocation or copy. `&*owner` borrows the erased payload as `&Shape`. Moving the owner preserves existing borrows, and early or scope-exit destruction invalidates them. The native pair fits in 16 bytes and destruction releases only the original data pointer. The supported payloads use trivial destruction and a native heap layout with at most 16-byte alignment.

```hue
let pending = try_alloc@(Circle { radius: 12 });
if pending == None { return 10; }
let owned: @Shape = pending.inner();
let reference: &Shape = &*owned;
let moved = owned;
let radius = measure(reference);
~moved;
```

Owning parameters, returns, general aggregate embedding and custom drop are gated. Growable arrays can hold these owners. [Native example](../examples/owned_shapes/main.hue) · [Checked move and use-after-drop examples](../examples/trait_value_docs/main.hue)

## Growable arrays

| Element type | Slot contents | Read access |
| --- | --- | --- |
| `Shape` | Inline payload and witness | `&shapes[i]` or `shapes[i].score()` |
| `&Shape` | A Copy reference descriptor | `shapes[i]` |
| `@Shape` | The erased owner of a separate allocation | `&*shapes[i]` |

`let mut shapes: @[Shape] = @[];` creates an empty local owner without an allocation. `shapes.try_push@(value)` takes one candidate and returns a Boolean. Use it directly as a condition or bind the result before branching. An inline value is stored inside the array's contiguous backing. A reference descriptor keeps borrowing its original referent. Moving an erased owner into a slot transfers the existing allocation.

```hue
let mut shapes: @[Shape] = @[];
if !shapes.try_push@(Circle { radius: 4 }) { return 1; }
if !shapes.try_push@(Rectangle { width: 3 }) { return 1; }
for shape in shapes {
    let score = shape.score();
}
```

On success, length increases by one and the initialized prefix keeps its order. A successful append creates a new logical backing identity even when the native address stays the same. Borrows of inline elements and views into the previous backing expire. Copied reference descriptors and borrows of separately owned payloads retain their original referents. A refused append preserves the backing, length, contents and views. The offered non-Copy value is consumed on either outcome. Refusal destroys an offered heap owner and invalidates any borrows into that payload.

Native capacity begins at four slots on first successful allocation and grows geometrically within the checked size limit. A scope using `Refuse` can append into spare capacity. A full array requires storage and returns `false` under `Refuse`. Cleanup visits owning slots in reverse order and frees the backing with the hosted provider. `for shape in shapes` borrows each owning element while visiting it in index order.

The current subset tracks local array length and capacity on each reached verification path. It supports checked indexing, iteration within the proof budget and read-only descriptor slices such as `&[&Shape]`. A growable array of supported Copy elements can now move across a private Hue function boundary, including in Option and ordinary owning records, preserving its unique backing and destructor obligation. The caller proves indexing against an abstract initialized length; no new allocation is performed by moving a descriptor. Native C and Cranelift use the same semantics. A named incoming Copy-element array may now grow under the hosted allocator or use Refuse with verified conditional success. A successful append proves the previous length is a valid index into the new initialized prefix and invalidates older backing views; refusal preserves the owner, length and older views. Native custom slot-provider identity, projected-owner growth and removal, transfer of non-Copy elements, moving out a projected owning slot, and construction with a nonempty literal remain outside this subset. No public foreign ABI exposes the descriptor. [Runnable mixed example](../examples/growable_shapes/README.md) · [Checked refusal and stale view examples](../examples/growable_trait_docs/main.hue)

## Owning storage design

The fixed grouped example uses one fallible allocation for aligned concrete arrays. It visits those arrays in an explicit application order through borrowed descriptors or in type order through generic kernels. Both traversal orders are independently tested and produce different order-sensitive results. Standard-library maps with existential values, a generic batched iterator, and automatic batching remain planned. [Fixed grouped example](../examples/grouped_shapes/README.md)

An order index over aligned concrete groups is a promising owning representation. Inserting a value would initialize one group slot and publish exactly one order entry. A transactional growth operation must secure the required capacity before moving visible backing so failure leaves the original values and valid views intact. The group maintains the issuing allocator identity and each slot's cleanup obligation. Removal maintains the order index and either transfers or destroys the retired owner. Explicit batched traversal may visit groups directly when the caller permits reordering. The same value storage could serve a map with a separate key index. Neither ambient reordering nor runtime grouping is part of the current borrowed representation.

The [growable array benchmark](../benchmarks/GROWABLE_TRAITS.md) measures native growth and traversal against Rust enums and boxed trait values. The [representation experiment](../benchmarks/TRAIT_REPRESENTATIONS.md) compares individually boxed payloads, ordered type groups and borrowed descriptors. The [native dispatch benchmark](../benchmarks/TRAIT_DISPATCH.md) measures Hue's implemented slice paths against matching Rust kernels.
