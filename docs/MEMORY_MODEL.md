# Hue memory model

This document defines the source-level behavior of supported operations. Storage identities, values, permissions and ownership are semantic concepts. Their representation in a compiler, ABI or allocator is independent. [Verification and evidence](VERIFICATION.md) describes the current checker.

## Storage and values

Register promotion is a native representation choice for inline values. Addressable fixed locals use native frame storage when needed. Neither choice grants heap ownership or changes the checker’s rules for live storage, initialization and aliases. [Local storage promotion](MEMORY_OPTIMIZATION.md)

A borrowed `&Trait` descriptor retains the referent's storage identity and the selected implementation. Copying it copies that handle, with no allocation or transfer of destruction responsibility. The verifier checks receiver lifetime and read permission at each dispatch. Arrays and read-only slices of descriptors preserve their element order. [Trait collections](TRAIT_COLLECTIONS.md)

Static scalar objects live for the process. Their initial values are checked independently of source declaration order. They have stable module-qualified identities. Mutable statics must be accessed through ordinary verified runtime operations. The supported subset uses direct, sequential access. The checker does not expose a static address or transfer static ownership. [Static storage rules](STATIC_STORAGE.md)

| Form | Storage and authority |
| --- | --- |
| `[T]` | Scope-local owner of a bounded region with a dynamic initialized prefix. Append preserves backing. See [data stacks](DATA_STACKS.md). |
| `#[invariant(Initialized(data, len))]` on a record | In-place array field with a checked live prefix. Append writes one Copy value before publishing its length. A checked slice survives logical truncation and observes subsequent writes. [Inline storage rules](RECORD_INVARIANTS.md#initialized-inline-prefixes) |
| `T` | An inline value. A binding owns its inline contents. Moving or copying an inline aggregate follows its element types. |
| `@T` | A unique owner of a heap object containing a `T`. Copying this owner would duplicate release responsibility and is forbidden. `*owner` denotes its object. |
| `Shared<T, Mode>` | One strong ownership obligation for a shared heap payload. |
| `Watch<T, Mode>` | One observer obligation for shared metadata. It does not own the payload. |
| `@[T]` | A unique owner of initialized elements in a growable heap array. Indexing addresses an element, and length counts initialized elements. Capacity and layout are internal to the runtime. |
| `Trait` | A move-only inline value with a captured implementation. A borrow follows the inline storage identity. |
| `&T` | A non-owning reference to a live, initialized `T`, with read permission. |
| `&mut T` | A non-owning reference to a live, initialized `T`, with nonexclusive read and write permission. |
| `^T`, `^mut T` | A typed raw address. A raw address can name uninitialized storage or have opaque provenance. Access requires proof of the target and its permissions. |
| `&[T]`, `&mut [T]` | Non-owning views of a range of array backing with a length and the corresponding permission. |
| `string`, `@String` | A read-only UTF-8 view and a unique growable owner. Length counts bytes. Text literals have immutable static storage. |
| `InlineString<N>` | An inline value with room for N bytes plus an initialized length. A view borrows the original backing. |
| `HashMap<V>` | A move-only inline descriptor owning entries, independent UTF-8 keys and any stored owners. |

A storage instance has an identity unique among instances, even when an implementation reuses an address. Provenance identifies an instance and the object or subobject within it. A pointer copy or permitted view conversion preserves provenance. A slice conversion from a pointer to a heap array observes its current backing. A move of the owner preserves that backing until an operation destroys or replaces it. Taking the address of an inline binding targets that binding's storage.

A typed access identifies one live instance and an in-bounds, properly aligned object or subobject of the requested type. It needs read or write permission as appropriate. A read needs an initialized value. Alignment and typed layout are implicit guarantees of typed storage creation in the current subset. Raw allocation, byte views, fabricated pointers, integer-to-pointer conversions, one-past arithmetic, packed access and layout reinterpretation have no supported source semantics here.

Each freshly initialized inline array has exactly its declared element count. All initialized elements have their declared type. A declared but uninitialized local has storage, with no readable value. Assign directly to the named local or use `init(address, value)` to initialize it through a tracked writable raw address. `init` establishes the value of one whole Copy object. It requires live, correctly aligned, uninitialized storage, with write permission and enough extent for that object. It evaluates the address and then the value, and validates the selected storage for the write. After initialization, every alias observes the initialized object. Partial initialization and moves of owners out of projected elements remain outside the supported subset.

## UTF-8 view lifetimes

A `string` descriptor and its `.bytes()` slice retain the backing identity and the range justified by validation. A returned `string` or `Option<string>` may refer to static literals or live caller inputs. The checker projects returned backing paths onto arguments at each call. It rejects local backing that would expire on return. When several sources are possible, all must stay valid. Literals may share storage.

An overlapping write invalidates existing views. Revalidate the modified bytes for subsequent text use. A proven disjoint write leaves the view usable. This permits sequential and disjoint access through nonexclusive references. A writable argument that could modify the backing of a text argument during the same call requires separation. Moving or replacing inline backing, ending its scope, releasing owned bytes or potentially relocating them ends the affected proof. A proven in-capacity append preserves an existing prefix view. Failure preserves the old allocation.

## Access, aliasing and evaluation order

`&place` requires a live initialized place. `&mut place` additionally requires write authority for that place. `^place` and `^mut place` obtain a raw address from an addressable place. The writable form also needs write authority. The compiler records the same provenance and projection for known storage. `*p` denotes the target of a reference, raw pointer or owner. A mutable binding permits replacing its value. A writable reference or raw pointer permits modifying its pointee even when the handle binding is immutable. A write through `@T` requires a writable owner place.

Use references in interfaces that receive live, initialized objects. `^*reference` obtains a raw address with the same tracked target. `raw.as_ref()` and `raw.as_mut()` explicitly produce `&T` and `&mut T` from a sized typed raw address. The checker establishes provenance, lifetime, alignment, bounds and initialization at the conversion. `as_mut()` additionally requires a writable raw address with write permission. `&*raw` and `&mut *raw` establish the same obligations through a dereference and a borrow. The resulting reference retains the address's storage identity, projection and lifetime. Destroying, relocating or ending the storage invalidates access through either form. These conversions require no runtime check. A checked writable reference to a sized object can also be passed or bound as a read-only reference to the exact same type; Hue inserts the equivalent of an explicit `&*reference`. Both addresses identify the same live storage, with no copy, allocation, or runtime check. This conversion cannot upgrade permissions, reinterpret a nominal type, or extend the backing lifetime.

`hue lint` suggests references for selected proven raw locals and private read-only parameters. It uses verification evidence for the backing and checks how the address is used. Address observation, escape and exposed interfaces disqualify a suggestion. For a simple local borrow, `hue lint --fix` can rewrite the initializer and reverify the project before saving.

Raw addresses that cross an ordinary function boundary are opaque unless the call satisfies a supported whole-object contract. A read-only raw parameter with `Readable(p, 1)` or `Initialized(p, 1)` requires a tracked, live and initialized argument. An initialization function takes a writable raw parameter, requires `Writable(p, 1)` and `Uninitialized(p, 1)`, and proves `Initialized(p, 1)` on return. The checker verifies these boundaries for one pointer parameter to a supported scalar or self-contained Copy record and tracks the initialized backing in the caller. Raw results carry no such evidence. Non-nullness establishes no storage identity or access permission. An opaque raw access fails with `HUE-M021`. Exporting raw provenance, address arithmetic and recovering provenance for opaque addresses remain outside the verified subset.

Two writable references or raw pointers may address the same initialized location. In one sequential execution, a write through either makes its new value visible through the other. The verifier invalidates earlier facts about contents that may have changed, including facts established through read-only aliases. Facts about copied scalar snapshots remain valid. A write to an initialized element preserves array length and backing. A successful heap-array append creates a new logical backing identity and invalidates old views and addresses. Data-stack append preserves backing, and successful pop ends existing view lifetimes before a removed slot can be reused. Destruction and scope exit likewise invalidate access through tied aliases. A stale raw address can remain a value while an access through it is invalid.

`base[start..end]` borrows the half-open range of initialized `Copy` elements. Hue proves `start <= end <= base.len()` for the `usize` endpoints. An empty range is valid through the end of the backing. Index `i` in the new view denotes `start + i` in the base. A range taken directly from a named, owned inline array grants element write access, including when the binding uses `let`. Reassigning that binding, assigning through a direct index, and taking `&mut` still require `let mut`. Other places use their existing write authority. Ranges of read-only references and views are read-only. Nested views compose offsets and keep the backing lifetime. Copying a view copies its handle.

A verified function may return a read-only prefix of one direct inline or uniquely owned array field of an immutable caller record. If branches select different zero-based prefix lengths, the returned descriptor supplies the actual captured length, bounded by the caller backing. Distinct backing fields and differing offsets remain rejected by this rule. A caller checks the returned length before indexing; changing a record length field later does not change the already returned descriptor.

The proof-only predicates `SamePlace` and `SameInstance` track two different properties of a reference. Replacing an object or any enclosing object retires the current instance proof, even if the replacement has equal contents. A write confined to a field preserves its parent's instance. A copied reference or a reborrow of the same target retains its original evidence. Borrow the field again from its enclosing storage to identify the replacement. A possible write without a precise footprint can conservatively lose this proof. A missing proof establishes neither the positive predicate nor its negation. [Reference contracts](CONTRACTS.md#memory-predicates)

Views can overlap, including at a location both views write. Each operation checks its own lifetime, bounds and permission. `Disjoint` compares backing coordinates and is available when a contract genuinely needs separate regions. A bounded index captures its possible positions when a pointer is created. Proven disjoint projections retain their facts after a write. Native lowering can remove an unobservable address by promoting the local. Remaining views use an ordinary data pointer and length without exclusive-reference metadata. [Origin tracking and local promotion](MEMORY_OPTIMIZATION.md)

A verified function can now receive two read-only primitive scalar slices and one writable primitive scalar slice when each complete reader extent is proved `Disjoint` from the complete writer extent. Readers may overlap or be the same view. Additional plain scalar and unit-enum arguments carry no pointer authority. This does not add Rust-style exclusivity or infer separation from syntax alone: missing or partial extent obligations are rejected, and calls must prove both obligations. Pointer-bearing payloads, owners and additional writable views do not enter this particular verified interface domain.

Function arguments and aggregate elements evaluate in source order. Indexing selects the base and then evaluates the index. A range selects the backing, evaluates the lower and upper endpoints in that order, and requires that backing to remain live. Assignment selects the destination, reads its old value for compound assignment, evaluates the right operand and writes the result. Function boundary proof checks apply to the evaluated arguments. Short-circuit operators evaluate the right operand only on the path that needs it. Return and value-producing block exits evaluate their result before ending the locals whose scopes they exit.

A direct runtime branch can include a checked writable call, consuming owner, or audited foreign handle operation in a lazy condition. The checker evaluates each feasible `&&`, `||` or `!` path in source order and keeps separate memory and ownership states, including the skipped path. It never replays an effectful operand to infer a fact. For example:

```hue
fn clear(index: &mut usize) -> bool
    ens: [*index == 0, result == true]
{ *index = 0; true }

fn select(flag: bool) -> i32 {
    let mut index: usize = 1;
    if flag && clear(&mut index) {
        let one = [41];
        return one[index];
    }
    let two = [3, 42];
    two[index]
}
```

The first branch proves index zero after the write; the second retains index one because the write was skipped. A direct executable Boolean value such as `let b = flag && clear(&mut index);` now materializes the result as true or false on the corresponding CFG edges, preserving both states through the join. A later `if b` establishes the facts of the evaluated edge; it does not call `clear` again. A conditionally consumed owner must likewise be cleaned up on the skipped edge, and remains unavailable on the consumed edge. Read-only expressions keep their compact form. This does not yet generalize conditional effects nested inside arbitrary operands or compile-time/proof expressions. Excessively branching conditions remain subject to the existing bounded path budget.


## Copy, move and destruction

Integers, booleans, unit, characters, and pointers are Copy. An inline array, an option or a record is Copy exactly when its contents are Copy. A record projection inherits the storage instance and access permissions of its base, and identifies its field within that instance. Copying an aggregate copies its values and any pointer provenance, without granting new access or release permissions. Copying owning heap storage is forbidden.

A consuming use of a non-Copy value transfers destruction responsibility once. The previous binding loses its initialized value. Moving a heap owner locally keeps the heap object alive, so aliases to that object survive the move. At a supported call that consumes an owner, the caller loses access through existing aliases. A returned owner grants fresh authority for subsequent borrows. The compiler requires a verified ownership boundary and disallows borrowed-pointer arguments alongside consuming owners. An operation on the moved-from binding requires a supported reinitialization first. Reassignment to a Copy destination replaces its old value with no heap cleanup responsibility. An owner slot requires vacancy instead.

`~value` destroys the initialized owned value of a named local. Scope exit destroys remaining initialized locals in reverse binding order. Ownership nested in arrays is destroyed in reverse index order. Record fields are destroyed in reverse declaration order. Moving a whole record transfers the release responsibility of its owning fields. An absent option destroys no payload. A consuming match on a present owning option either moves the payload into an arm binding or destroys the ignored payload when control leaves the match. An initialized present option destroys the payload it still owns. Each heap owner destroys its contents, ends its backing lifetime and releases the backing through the responsible allocator. Moved, explicitly destroyed and uninitialized bindings carry no later cleanup obligation. `return`, `break`, `continue` and ordinary scope exit run the cleanup for the scopes they leave. Divergence by itself does not reach a scope exit.

The built-in ownership rules drive the current compiler. The source `Copy`, `Clone` and `Drop` traits reserve names for future integration. The planned `Clone` operation creates a separately valid value under a verified effect and failure contract. A planned custom `Drop` hook runs once on an initialized receiver with its fields live. After the hook returns, remaining initialized owned fields are destroyed and any outer heap backing is released. A hook cannot consume its own release responsibility a second time, escape a short-lived receiver, or rely on unwinding for cleanup. Field ordering and interactions with partial moves require rules before custom destruction is enabled.

### Ownership inside maps

Insertion transfers its argument to the operation. A successful insert hands ownership to the table. On failure the operation releases the incoming value. Either outcome ends pre-insertion aliases to the incoming owner. Key comparison or copying finishes before releasing any value that might supply those bytes. Removing an entry transfers its value and releases the key. Destruction releases all remaining entries.

A text view returned by `HashMap<@String>.get` depends on that map's backing. A successful insert, a potentially mutating removal, destruction or a consuming call ends the proof. Branching directly on insertion preserves prior map views on failure. A boxed Copy lookup produces an independent value. See [map operations](STANDARD_LIBRARY.md#growable-string-key-maps).

### Refilling an owner slot

A named mutable local with a supported owner, owning record or optional owner
may receive a named value of the corresponding type, including
the ordinary implicit wrapping of `@T` into `Some`. A local option also
accepts `None`. The checker proves the local is uninitialized, moved,
explicitly destroyed or known `None` on every path reaching the assignment.
It checks vacancy **before** the source move. Neither assigning `None` nor
assigning a slot to itself may silently drop a live owner. Unknown
occupancy requires a guard. Unsupported targets or expressions such as
projected stores and direct calls still reject; bind the source first.

A consuming `.inner()` moves the whole owning option. That local cannot be
observed until it is refilled. Setting it to `None` makes absence observable;
it is not necessary if the next operation just restores the owner.
Rebinding a moved local does not revive pointers into its prior binding.
An independent view of its heap allocation survives an ordinary local
move, but not a release or consuming call. This is storage liveness,
not a promise that all aliases to the job are absent.

In [the job example](../examples/memory_relationships/owner_slot.hue),
cancellation returns an absent slot and releases the active owner.
The continuation instead moves it back, transfers it to the caller and
releases it in the consuming function. Both backends use the existing
owner representation and source clearing; there is no runtime vacancy
test added by assignment. See [the negative cases](../examples/memory_relationships/owner_slots_fail.hue).

## Shared ownership

A shared allocation has an initialized payload and a control block with a strong count and an observer count. These are separate lifetimes even if a target stores both in one allocation. A constructor consumes its payload into fresh storage and creates the first strong handle. Both handle types are move-only. A move transfers one counted obligation. Copying an ordinary pointer into the payload never changes a count.

`share()` acquires one strong handle to the same payload. `watch()` adds one observer. `upgrade()` acquires a strong handle only while the strong count is nonzero. A successful upgrade never resurrects a destroyed payload. These operations use the existing control block and have no allocation effect. The two counts are unsigned 64-bit counters. An increment requires a proof that the applicable count is below its maximum. A failed proof rejects the operation. There is no wrapping, saturation or implicit trap.

Releasing the final strong handle destroys the payload once and invalidates every pointer into it. Releasing an observer cannot destroy a still-live payload. The allocation can be released when both counts reach zero, through the allocator that issued it. `borrow()` obtains a read-only pointer to the current payload identity. It carries no lifetime extension. Returning that pointer across a function boundary requires a supported lifetime contract.

`Local` and `Atomic` select separate types at compile time. Local counts need only sequential updates. A future Atomic implementation must make upgrade atomic with respect to the last strong release and supply a synchronization rule for published initialization and destruction. It does not grant synchronized access to the payload. The current verifier permits only sequential uses in both modes.

The supported payload set excludes pointers, `Shared`, and `Watch`, including inside aggregates and unique owners. This rules out cycles in the verified subset. Built-in payload cleanup may release nested unique owners. Custom `Drop`, reference-bearing payloads, cycles, and shared-handle transfer across call boundaries require further memory-effect and ownership rules.

## Options and failure

`Option<T>` contains an absent tag or one initialized payload. Testing a stored option against `None` observes only its tag, including for an owning option. Testing an owning temporary drops that temporary after observing its tag. A consuming `.inner()` requires proof of presence, then copies a Copy payload or transfers a non-Copy payload from a supported place. This invalidates the moved-from owning option. `left ?? fallback` consumes or copies the left operand using its ordinary value rules, yields its payload if present, and evaluates its fallback only if absent. The frontend supports concrete or path-proven owning cases. Conditional effect merging for an unresolved fallback and moves out of projected owning places remain limited.

Indexing requires `0 <= i < len`. Arithmetic is mathematical within the selected integer range. Division requires a nonzero divisor. Signed division and remainder exclude the minimum integer paired with `-1`. These operations and option extraction have safety preconditions. A failed proof rejects the program, and a runtime check is expressible as ordinary control flow with a deliberate result or alternate action. No automatic trap, implicit wrapping or implicit recovery is inserted.

Allocation requires an `@fn` body. A potentially allocating call also requires its postfix `@`. Built-in cleanup can release owned storage inside an allocation-free `fn`. The proof reports allocation, resizing and deallocation separately. `try_alloc@(value)` evaluates one supported self-contained Copy value and requests fresh, suitably aligned storage. Refusal returns `None`. Success returns one owner of the initialized value. Its allocation and provider identities stay the same through moves and lexical selection changes. The hosted implementation uses `malloc` and `free` under the target allocator's contract. The `Refuse` provider issues no storage. [Scoped provider rules](ALLOCATOR_SELECTION.md)

Infallible allocation and growth are rejected if success is unestablished. The frontend-only `--assume-allocation-success` supplies a conditional normal-path premise. Reports identify the direct sites and callers that rely on it. A required provider must still be present and supported.

An empty growable array owns no heap allocation. `array.try_push@(value)` evaluates the candidate once. If spare capacity exists, it initializes the next slot without an allocation request. Otherwise the hosted provider attempts to grow the backing. The implementation bounds the requested size before calling the allocator. Refusal preserves the original owner, backing identity, initialized prefix and views into it. Success appends the candidate and ends the previous backing's logical lifetime, including an append that used spare capacity. On both paths a non-Copy candidate is consumed. On refusal, its cleanup still runs, so a separately owned candidate's borrows expire. [Growable array rules](TRAIT_COLLECTIONS.md#growable-arrays)

Erasing a supported concrete owner into a local `@Trait` transfers destruction responsibility for the same allocation. Borrowing it with `&*owner` preserves read-only permission and records that allocation as the referent. An owner move changes the binding responsible for destruction, so an established borrow remains usable until the allocation is destroyed. Scope exit and `~` both invalidate those borrows. A witness table describes the selected implementation and supplies no storage authority. [Trait value rules](TRAIT_COLLECTIONS.md)

Erasing a supported concrete value into a bare `Trait` initializes an inline payload and captures the implementation. Moving it ends the old inline storage identity. A borrow of an inline trait slot belongs to the array backing, and a borrow of a separately owned payload belongs to that payload allocation. Moving the backing's owner leaves its allocation in place. Growing the backing can move the owner slots while preserving the payload allocations.

## Representations and boundaries

On current native x64 targets, supported concrete Copy records have declaration-order fields, padding before fields as required by natural alignment, and trailing padding that rounds their total size up to their alignment. `#[align(n)]` raises the minimum alignment of a private-ABI record up to 16 bytes. `size_of`, `align_of` and `offset_of` expose compile-time layout constants. Padding does not become initialized user storage. Layout queries confer no permission to reinterpret bytes. `#[abi(C)]` uses the target C layout instead. The private layout rules permit equivalent C and Cranelift code generation within this target profile.

Integer widths are explicit, and this frontend currently models `usize` and `isize` as 64-bit. Integer literals may take a contextual integer type when representable. Operands generally require equal types. Current conversions include a payload to a present option and supported array-pointer to slice views. An initialized `char` is a Unicode scalar. `string` contains valid UTF-8. Bool encoding, byte order, alignment values, padding, pointer size, option encoding, niche layouts and external calling conventions are not fixed by this frontend. The semantic contracts remain valid under a future target layout that respects them. No unrestricted numeric, pointer or layout cast is provided here.

Owned workers receive copied scalars. Scoped partition workers may instead borrow one writable element or chunk. Hue checks each worker independently and bounds its external reads and writes to its assigned region. The Memory Checker proves concurrently writable views disjoint, and the trusted host adapter joins the workers before returning access to the caller. General shared atomics and shared owners need additional publication, lifetime, and synchronization rules. [Hosted threads and partition proofs](SCOPED_THREADS.md)

The frontend checks C signatures, target layout and the caller side of supported foreign contracts. A trusted read receives borrowed, aligned, initialized memory over a verified extent and leaves the Hue storage and its authority intact. The assumption that C honors that boundary is visible and transitive. Raw nullable values carry no access authority. [C interoperability](FFI.md)

An explicitly acquired opaque C handle establishes a resource identity and a matching release obligation, not valid Hue-accessible storage. Its null and live states are path-sensitive. A named incomplete C pointee has no value layout, and pointers with distinct header/tag identities cannot substitute for one another. Copies and read-only views share the same lifetime and cannot be read after release. Hue checks every opaque argument in a multi-handle call without attaching runtime metadata. [C-owned handle protocol](FFI.md#callbacks-and-c-owned-handles)

A growable owning `@[T]` with self-contained Copy elements supports
allocation-free `pop() -> Option<T>` on a mutable local or exact nested field
of that local. A successful pop returns the last initialized element and
decrements length without reducing capacity; later append may reuse that
slot. The verifier invalidates pre-pop views of that backing, not sibling
fields. Known-empty pop preserves the backing and returns None. An abstract
possibly-empty pop conservatively ends prior views even if the actual array
turns out empty; it tracks the remaining initialized extent and a potentially
present Copy result. A proven nonempty extent establishes presence and the
strictly smaller length. Non-Copy elements, arbitrary dereferenced owners,
and exact conditional failure-view refinements remain future extensions.

The irrefutable named product destructure of an ordinary record with exactly
one owning field and otherwise self-contained Copy siblings consumes the
whole input. The compiler evaluates the input once, reads Copy fields before
moving the sole owner regardless of written pattern order, and destroys the
owner immediately if its pattern is a wildcard. Multiple independent owning
fields still require atomic splitting rather than partial moves. Generic
record type arguments are currently limited to Copy data.

Plain closed generic records may specialize a direct type-parameter field to
an owned String or a growable array of supported Copy elements, using the same
native record ownership and layout checks as ordinary records. For example,
`Decoded<@String>` and `Decoded<@[u8]>` can move through concrete Hue functions
and consume their single owning field by destructuring. Generic function
type-argument inference, generic enum ownership, embedded parameterized
non-Copy containers, invariant-bearing templates and C ABI representations
retain their previous restrictions.
