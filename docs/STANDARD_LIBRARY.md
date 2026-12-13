# Standard library design

Hue exposes one public namespace, `std`. The library entry is [`std/src/lib.hue`](../std/src/lib.hue), with ordinary Hue modules, declarations, imports and contracts. Core functions use the same source pipeline, type checker and Memory Checker as application functions. The same core modules are available in hosted and freestanding projects.

Standard library modules use paths relative to `std/src`. For example, `std/src/collections.hue` defines `std::collections`, and `std/src/collections/slots.hue` defines `std::collections::slots`. APIs use `export` and shared implementation helpers use `pkg`.

## Source discovery and verification

A project that refers to `std` loads the source package automatically. Inside the package, `pkg::` starts at the library root. In application code it starts at the application root. Cross-package imports use `std::` and ordinary public visibility.

With the checkout or bundled library, the resolver loads the entry and follows active imports, qualified paths, aliases and their dependencies. For example, `use std::primitive::min_i32;` loads `lib.hue` and `primitive.hue`. Each loaded module is checked in full, even for calls in unused functions. Compiler-generated paths such as async task support and implicit primitive methods such as `.to_c()` and `.clone@()` can also add modules.

Direct library audits still visit the whole tree. A program combining std with pattern macros also uses full discovery because expansion can assemble a path after import resolution. Replacement libraries and unrecognized installations retain full discovery because they can define implicit trait implementations in arbitrary modules.

The portable compiler always uses its bundled `std/src/lib.hue`. Other builds honor an absolute `HUE_STD_PATH` override. The override accepts an entry file, a directory with `lib.hue`, or a directory with `src/lib.hue`. A directory containing both entries is ambiguous. Without an override, discovery checks `std/src/lib.hue` beside the compiler, under its parent installation directory, and under the compiler's build source root in that order. An arbitrary application directory cannot shadow the installed library.

Check the library directly with `cargo run -- check std/src/lib.hue`. Within a checking session, unchanged library ASTs, typed bodies and proofs can be reused. A different application in the same process can reuse verified std reports and reconstruct its interfaces from current source. The cache requires the same loaded library paths and exact content, verification settings and allocator policy. The library must have no calls into the application. Cached spans and function IDs are rebased to the new project. New processes read and verify their own inputs. Edits to a library body, contract or dependency go through ordinary cache validation.

Portable std proof snapshots keep independently verified functions. Trusted OS and codec declarations and functions relying on them are checked in the new project. C and Cranelift emit reachable Hue functions from the entry point, required exports and runtime roots. Reaching a standard-library foreign interface selects its C translation unit, which can contain several operations.

To audit the entire library, run `hue verify std/src/lib.hue --json` from the matching distribution root or `cargo run -- verify std/src/lib.hue --json` in the checkout. The entry must be the same file the compiler uses for `std`. File I/O and native codec wrappers rely on foreign contracts, so the overall status is `CONDITIONAL`. Inspect `verification[].summary.assumes_foreign_contracts` to find those wrappers.

An application inherits these assumptions only through the std functions it calls. For example, pure RLE decoding can stay `VERIFIED` even when the same report lists native codec wrappers. Use `hue build --deny-trusted-c` to reject trusted C at build time.

## Implemented source interfaces

| Module | Available operations |
| -- | -- |
| `std::primitive` | `min_i32`, `max_i32`, `nonnegative_i32`, and the `Zero` trait with an `i32` implementation |
| `std::option` | `or_i32` and `is_some_i32` over the built-in option type |
| `std::result` | `Result<T, E>` for supported Copy payloads and `WriteResult` for allocation-free writes with explicit capacity errors |
| `std::array` | Read-only slice length, guarded and optional element access, checked last index, bounded fixed-array traversal and allocation-free `sort_pair_i32` |
| `std::iter` | Cursor traits and lazy range, take, skip, zip and enumerate. [Iteration](SPEC.md#iteration) |
| `std::alloc` | Selectable hosted and refusal providers, source bump reservations, fixed buffers, and a reusable scalar pool |
| `std::memory` | [Replace, take and swap Copy values](#memory-helpers), check initialization, read or compare integers, release an `@i32`, and use `Shared<T, Mode>` and `Watch<T, Mode>` |
| `std::string` | Count the bytes in a borrowed UTF-8 string |
| `std::ffi` | Profile-aware C scalar names, C strings, and the source-defined `CRepr` trait for C-boundary conversions. [C interoperability](FFI.md) |
| `std::proof` | Generic, source-defined `InBounds` and `ReadablePrefix` predicates. [Proof contracts](CONTRACTS.md) |
| `std::math` | Inline float, signed and unsigned vectors; row-major float matrices; scalar dot products, transpose and multiplication |
| `std::clone` | Allocation-aware `Clone` with a concrete `i32` implementation, plus allocation-free `copy_at<T: Copy>` and `clone_into_i32x3` |
| `std::collections::buffer` | Allocation-free generic `try_push`, `get`, `take` and `replace` over caller-owned optional slots |
| `std::serialize` | Allocation-free `Serialize` trait and an i32 record derive |
| `std::io`, `std::bits` | Checked byte, endian integer, variable-length integer and bit-field operations over borrowed buffers. [Asset I/O](ASSET_IO.md) |
| `std::parallel` | Scoped joins, reusable pools, indexed map and zip, stable filter, fixed-block reductions and proof-checked mutable elements and chunks. [Worker pools](SCOPED_THREADS.md#worker-pools) |
| `std::thread` | Owned scalar threads and a bounded scalar request/result channel. [Standalone workers and channels](SCOPED_THREADS.md#standalone-workers-and-channels) |
| `std::task` | Native inline task states, scoped child composition, elapsed tick timers, and a monotonic manual clock. [Native async tasks](ASYNC.md) |
| `std::fs::async_io` | Bounded worker-backed reads with nonblocking polling and join-before-release cancellation. [Hosted file reads](ASYNC.md#hosted-file-reads) |
| `std::fs` | Hosted files, bounded bulk transfers, metadata and directory iteration. [Asset I/O](ASSET_IO.md) |
| `std::compress` | Verified RLE runs and short LZ4 literal blocks, plus bounded buffered and streaming Zstandard and raw DEFLATE. [Asset I/O](ASSET_IO.md) |
| `std::collections` | `SlotMap<T; N>` and `SlotKey` for inline, generation-checked storage |
| `std::collections::slots` | Four inline optional integers with allocation-free insertion, lookup and removal |

For example, `array::get_i32(items, i)` exposes a caller obligation on the index and proves its result equals the element at that index. `array::try_get_i32` keeps the check inside the callee and returns `None` on an invalid index. The implemented helpers do not allocate or require an OS. `std::math::x` and `y` prove their results equal the selected coordinate in the supplied view. These examples use concrete helpers; the checked generic slice helpers below support Copy elements. The modular checker supports two writable Copy slices when the caller proves a full-extent `Disjoint` requirement.

```hue
#target[freestanding]
use std::array::get_i32;
use std::memory::read_i32;

fn sample() -> i32 {
    let values = [10, 20, 30];
    let selected = get_i32(&values, 1);
    read_i32(&selected)
}
```

The planned names `std::collections::Map` and `std::path::Path` are opaque source declarations. They have no layout or operations in this phase. `std::memory::Allocator`, `std::marker::Copy` and `std::ops::Drop` are source trait identities reserved for future compiler integration. The frontend rejects custom Allocator and Drop implementations until their compiler integration is available. Built-in cleanup and source helpers that consume an owner can release storage in ordinary `fn` bodies. The source `std::syntax` module declares procedural signature types and supports the bounded record attribute evaluator.

### Fixed-size math

Import float vectors `Vec2`, `Vec3` and `Vec4`, or use `IVec2/3/4` and `UVec2/3/4` for signed and unsigned 32-bit integer components. The old `Vec2i` and its coordinate helpers still work unchanged; it remains a distinct legacy record. Integer vectors are storage types in this slice and gain no implicit wrapping or saturation.

`Mat2`, `Mat3` and `Mat4` store rows as `r0`, `r1`, etc. `mul_vecN(m, v)` treats `v` as a column vector. `mul_matN(a, b)` computes `a Ã— b`, so for column vectors it applies `b` first. `transposeN` and `dotN` use the same dimension suffix (`N` is 2, 3 or 4). Float vectors also have component-wise `addN`, `subN` and `hadamardN` helpers. For a runnable sample, see [std_math.hue](../examples/valid/std_math.hue).

These are portable, allocation-free Hue records, not compiler primitives. Their fields don't imply special SIMD alignment, a vector register representation, or a fixed C ABI.

### Structural facts, implementations and derives

The [trait policy example](../examples/trait_policy/main.hue) uses one record with a logical value and a cache flag. An exact copy preserves the flag, an independent clone resets it, serialization omits it, and a C consumer sees only the logical integer. These are separate decisions.

| Question | Who decides? | Example |
| --- | --- | --- |
| Can this value be duplicated without transferring an owner? | The verifier checks the supported structural `Copy` bound. No derive is necessary. | [`copy_at<T: Copy>`](../std/src/clone.hue) snapshots the source before writing, so equal indices work. Both indices still need a bounds proof. |
| How do I construct an independent value? | An explicit [`Clone`](../std/src/clone.hue) implementation chooses the policy. | `Clone::Sample::clone@(&original)` selects the record implementation. The trait allows allocation, even if this body does not allocate. |
| How does a value cross a C interface? | A [`CRepr`](../std/src/ffi.hue) implementation defines the representation and conversions. | Implement the leaf once. The generic `Option<T>` implementation uses `T::Repr` and its conversions, so `Option<Sample>` needs no new helper type. |
| Should a record have the standard word encoding? | The author opts into [`#derive[Serialize]`](METAPROGRAMMING.md) or writes an implementation. | Retained fields must resolve to `i32`. Skipped fields remain part of the record. |
| How does an owner get released? | The compiler checks moves and cleanup at explicit and implicit release sites. | A marker implementation cannot make an owning field copyable. Custom `Drop` implementations remain unsupported. |

A generic function with a `T: Copy` bound requests a property. It does not implement a trait for every matching type. Ordinary trait implementations require concrete receivers today. Associated-type traits support specific structural patterns, including `impl<T> CRepr for Option<T>`, rather than a blanket policy for every `T`. A generated implementation is checked the same way as a handwritten one. Only `Serialize` currently has a registered derive generator.

Consider compatibility when publishing an implementation. Hue permits adapters for a trait and type defined in other packages. A plain `impl` participates in build-wide coherence; adding another for the same resolved trait, arguments and receiver can conflict. For selectable providers use [scoped implementations](SPEC.md#scoped-implementations) where supported. Even distinct receivers can make a short call like `Clone::clone@` ambiguous. Qualify the receiver when multiple implementations are visible. A change to serialized field order or a public C representation can change the external format even when ordinary Hue calls still compile.

From the repo root, run:

```text
hue run examples/trait_policy --out trait-policy.exe
hue test examples/trait_policy/rejected/policy.hue
cargo test --test trait_policy
```

The [rejected examples](../examples/trait_policy/rejected/policy.hue) cover an invalid index, attempted ownership duplication, a missing implementation, an unregistered derive, missing nested representation, overlapping implementations and unsupported custom cleanup.

### Options and results

`std::result::Result<T, E>` is a source enum for supported Copy payloads. `Result<T, E>::Ok.inner()` extracts the successful value and `Result<T, E>::Err.into_error()` extracts the error. Call a variant method after matching or proving the active tag with `is`.

Built-in `Option<T>` supports exact `Option<T>::Some` and `Option<T>::None` types for supported Copy payloads. Existing parent options retain proof-checked extraction for owned payloads. [Option helpers](../std/src/option.hue)

`std::result::WriteResult` is an inline Copy enum with package-visible `Written(usize)` and `TooSmall(BufferTooSmall)` variants. Its public API consists of constructors and queries. `written(count)` records a successful count. `buffer_too_small(needed, actual)` requires `actual < needed` and records both counts. Use `written_count(outcome)` or `buffer_error(outcome)` with ordinary Option handling. A capacity error exposes its `needed` and `actual` fields. The API is allocation-free and works on freestanding targets. [Enum rules](SPEC.md#enums)

## Memory helpers

Use [`std::memory`](../std/src/memory.hue) for edits to initialized values. For shorter calls such as `mem::replace(&mut count, 0)`, write `use std::memory as mem;`. A separate `std::mem` module would duplicate the same API.

| Allocation-free Hue source | Behavior |
| --- | --- |
| `replace(slot, value)` | Copy the previous `T` from `&mut T`, store the replacement and return the copy. |
| `take(slot)` | Copy the previous `Option<T>` from `&mut Option<T>` and store `None`. An empty slot returns `None`. |
| `swap_at(items, a, b)` | Exchange two elements of one `&mut [T]`. Prove both indices in bounds relative to this view. Equal indices work. |

All three use the current self-contained `T: Copy` generic subset. Owners and pointer-bearing payloads are excluded. Aliases can observe the writes. Recheck option presence before extraction. The checker verifies that `take` clears the slot in its body, while caller facts about mutable storage can widen after a call. See [the runnable example](../examples/memory_relationships/copy_values.hue) and [rejected calls](../examples/memory_relationships/copy_values_fail.hue).

The single-slice interface fits the verifier's current call rules. A general `swap(&mut T, &mut T)` hits `HUE-M090` for two writable scalar parameters. Hue references remain nonexclusive. [Overlapping views](MEMORY_MODEL.md#access-aliasing-and-evaluation-order) are valid, and a specific operation can require `Disjoint`.

### Choosing the right operation

- **Layout.** The compiler folds `size_of::<T>()`, `align_of::<T>()` and `offset_of::<T>(field)` to byte counts of type `usize` for supported concrete layouts. The current x64 targets use a 64-bit `usize`. Field visibility applies. Equal layouts grant no byte access. Padding can be uninitialized.
- **Initialization.** Use `init(address, value)` for one whole Copy object in tracked, writable, uninitialized storage. `CanInitialize` combines the write and vacancy predicates. Converting a raw address to a reference needs proven provenance, lifetime, extent, alignment, permission and initialization. [Memory predicates](CONTRACTS.md)
- **Ownership.** Moving a named owner transfers cleanup once. Use [checked vacant slots](MEMORY_MODEL.md#refilling-an-owner-slot) for owner moves. `std::alloc` provides allocation policies and bounded reservations. A reservation or aligned address alone cannot establish a live typed value.
- **Bytes.** Use `std::io` for explicit little- or big-endian `u16`, `u32` and `u64` fields and `std::bits` for bit fields. At C boundaries, [`std::ffi::CRepr`](FFI.md) accepts only 0 and 1 for a boolean. Tagged values require a recognized tag and a valid active payload. The outer `Option` reports decoding success.

### Proposed extensions

1. **Checked ranges in Hue.** Extend [single-element copying](../std/src/clone.hue) with a disjoint, equal-length slice copy and an overlap-safe `copy_within` over one slice. Validate both ranges before writing. Copy backwards when the destination starts inside the source at a higher index. These operations duplicate Copy values. [Fresh output prefixes](../examples/memory_relationships/copy_prefix.hue) and moves that leave vacant owner slots require separate proofs.
2. **Typed zero in Hue.** Construct a known valid zero, as `std::primitive::Zero` does for `i32`. Add typed fills only where that value is defined. A Copy bound alone cannot justify clearing an arbitrary representation.
3. **Scalar bits in the compiler.** Hue source has no `f32` ↔ `u32` bit cast. Dedicated value intrinsics would need exact 32-bit round trips on both backends, including signed zero, subnormals, infinities and NaN payloads. Keep byte order in the I/O layer. Exclude pointers, owners, padding and types with invalid bit patterns. No generic safe size-based transmute or new raw escape hatch is provided. Foreign representation assumptions remain explicit [trusted contracts](FFI.md).

## Array storage and shared slice APIs

`std::array::get<T: Copy>` uses a bounds precondition. `try_get<T: Copy>` handles a dynamic index and returns `Option<T>`. Both verified Hue functions accept ordinary slices from fixed arrays, data-stack arrays and heap arrays. Bounded growth remains a compiler-understood operation. [Data-stack arrays](DATA_STACKS.md)

## Fixed-capacity buffers

The [Hue-source buffer functions](../std/src/collections/buffer.hue) accept borrowed slices of `Option<T>` with `T: Copy`. The compiler infers `T` from the supplied storage. Callers choose the array capacity and keep the logical length. `try_push` returns the new length on success and `None` on a full buffer or occupied slot. `get` returns a copy of the payload, or `None` for an empty or out-of-range slot. `take` clears an occupied slot and returns the prior value. `replace` requires a valid index and stores a new value, returning the prior option. All four functions are allocation-free and check on freestanding targets. [Integer and record example](../examples/valid/buffer_edit.hue)

The planned `std::collections::InlineBuffer<T; N>` uses `[Option<T>; N]` initialized with `[None; N]`, plus a length. Its insertion and lookup need only checked indexing and ordinary control flow. The source version needs capacity-generic bodies and repeated array initialization.

## Fixed-capacity slots

Use `SlotMap<T; N>` for a caller-selected capacity. The payload storage follows `[Option<T>; N]` semantics, with generation metadata alongside each slot. The API works on freestanding targets and exposes only allocation-free operations.

| Operation | Result |
| --- | --- |
| `SlotMap::new()` | An empty map of the expected slot-map type |
| `pool.capacity()` | Its fixed slot count |
| `pool.try_insert(value)` | An optional key. `None` means no reusable slot. |
| `pool.get(key)` | A copy of the matching value, if present |
| `pool.take(key)` | The matching value, if present, with the slot cleared and the old key made stale |

See the [freestanding entity example](../examples/valid/slot_map.hue) and [key scope and payload rules](SPEC.md#fixed-capacity-slot-maps).

`std::collections::slots` uses `[Option<i32>; 4]` for a small pool with stable indices. `empty_i32x4` creates four empty slots. `try_insert_i32x4` fills the lowest vacant index and returns `None` when full. `take_i32x4` clears a slot so it can be reused. Lookup and removal return `None` for empty slots and out-of-range indices. All four functions are ordinary `fn` and available on freestanding targets.

The array type fixes capacity while each option represents occupancy. The public type lets callers use ordinary array operations. The current verifier checks bounds and allocation effects, and can prove out-of-range lookup returns `None`. Callers of writable helpers continue from conservative memory facts after the call.

## Capability layers

| Layer | Current source support | Future capability |
| --- | --- | --- |
| Platform-independent | Scalar helpers, optional helpers, slice and inline-array algorithms, checked Copy updates, UTF-8 length and static trait calls | Generic algorithms and richer proof and lifetime contracts |
| Allocator-backed | Fallible scalar and fixed-aggregate allocation, local growable arrays, named fixed-slot pools and scoped provider selection | General owning providers, transferable collections, hash maps and text operations |
| Operating system | Hosted `std::fs` with Windows and POSIX C implementations | Target-specific process and other services |

Importing a library name has no allocation or OS effect. The compiler reports a hosted-capability error for freestanding imports under `std::os`, `std::parallel`, `std::thread`, `std::compress::zstd`, and `std::compress::deflate`. The pure byte, bit and RLE primitives work on freestanding targets. `std::fs` is checked separately: a dependency can include file APIs as long as the freestanding program cannot reach them. See the [portable dependency example](../examples/firmware_portable_dependency/README.md).

## Compiler and library boundary

The planned source `std::option::Option<T>` will be available through the prelude along with `Some` and `None`. The compiler will still verify `.inner()` and preserve lazy `??` semantics for that type. The frontend currently supplies the canonical option type directly.

| Built-in language operation | Why the compiler models it |
| --- | --- |
| Scalar types, operators and literals | Numeric ranges, representations and checked arithmetic |
| Array and slice indexing and lengths | Bounds, initialization and backing-storage identity |
| `size_of`, `align_of`, `offset_of` | Concrete target layout and field visibility |
| `init` | Whole-object initialization, storage identity and alias state |
| Pointer syntax and access | Provenance, read/write permission and liveness |
| Option construction, presence, `.inner()` and `??` | Presence proof and lazy fallback |
| String literals and byte lengths | UTF-8 literal validity and static backing |
| `@`, `try_alloc@`, growable-array `.try_push@()`, `~` and scope cleanup | Allocation effects, explicit refusal, storage generation and ownership |

Ordinary helpers have Hue bodies and use the built-in semantics above. The current SlotMap implementation has Hue-source declarations and dedicated typed IR operations. Creating tracked storage from an allocator-issued block would require compiler support. Ordinary collection logic, algorithms and traits remain source-level.

The shared types and their mode identities resolve from `std/src/memory.hue`. The frontend lowers construction, retain, observer creation, upgrade and borrow to typed operations. Cleanup uses the same move and scope rules as unique owners. This boundary supplies counted destruction and control-block lifetimes until source generic implementations, allocator primitives and verified `Drop` can express them. The [shared-ownership example](../examples/assumed-allocation/shared_ownership.hue) checks under the hosted allocation-success premise.

Copying may not duplicate release responsibility. The compiler currently models copying and cleanup directly. `Clone::clone@(&value)` calls through the may-allocate trait interface. The `i32` implementation is allocation-free and returns the original integer value. General heap-owning and generic Clone implementations remain future work. For reuse, `clone_into_i32x3` copies a fixed inline input into a writable slice without allocating. It reports insufficient room with `false`. The input is a fixed inline value, so the call needs no alias proof between source and destination. For interfaces with two writable Copy slices, the caller must prove a full-extent `Disjoint` requirement. This does not make arbitrary combinations of pointer parameters valid. Future `Drop` will supply cleanup compatible with `~value` and automatic destruction.

Run `hue doc std/src/lib.hue --test` to generate the source API reference and verify its marked examples. [Source documentation guide](HUEDOC.md)

## Allocation and manual storage

`std::alloc::Heap` and `std::alloc::Refuse` are built-in selectable providers. The hosted default is `Heap`. A custom root can select a checked fixed-slot policy and choose other named static pools in module and block scopes. These pools support the fallible ownership subset and cannot be mixed with hosted `Heap`. The `#allocator[provider]` directive sets the selection. Direct allocating calls inherit the caller's choice when their definitions do not select another one. Provider selection is part of native specialization. The owner's release responsibility follows its issuing provider. [Provider selection](ALLOCATOR_SELECTION.md)

`std::alloc::Allocator` is an ordinary source trait for bounded reservations in initialized existing storage. `Arena` and `StackArena` expose a typed inline bump region. `Pool` reuses initialized scalar slots with generation-checked leases. `FixedBuffer` reserves from caller-owned bytes. Ordinary structs can implement the reservation trait and must satisfy its range and effect contracts. These operations can run without an operating system or heap provider. [Manual storage API and custom implementation](MANUAL_STORAGE.md)

Reservations and leases are checked coordinates. They do not carry raw address authority, original-provider identity or unique release responsibility. The backing stays with the supplied arena, pool or slice. Source code models reset and release with explicit generation checks. Promoting a reservation made by these APIs to an `@T` owner requires a wider identity and lifetime model. The separate named fixed-slot adapter issues owners from compiler-reserved backing.

### Owning provider interface under design

A general provider needs to issue an independently verified, unforgeable region token recording provider identity, storage identity, alignment, extent and initialization. Allocation starts with uninitialized bytes. Logical release ends that token's lifetime and all derived views, including when an arena retains the physical backing. Recoverable resize needs to retain the old token and valid views on failure. Successful relocation requires new identity, preservation of the initialized prefix, and release through the original provider. Runtime-selected ownership and custom `Drop` need the same rules. The old `std::memory::Allocator` identity is still reserved for owning provider integration.

## Text, paths and maps

### Text

`char` is one Unicode scalar value, excluding surrogate code points. It fits a 32-bit representation and needs no heap. `&str` is a non-owning UTF-8 view bounded by a byte length. A literal such as `"Hello"` uses immutable static backing storage. `@str` owns a growable UTF-8 buffer. Length and capacity count bytes, and no terminator is required. Iteration over scalars decodes UTF-8. Byte slicing must prove UTF-8 boundaries before forming a text view.

Building `@"Hello"` allocates and copies the literal into an owned buffer. If `owned` has type `@str`, `&owned` creates a view of its backing bytes. The frontend checks byte lengths and rejects use after destruction. A mutation must preserve UTF-8 and the buffer's initialization invariant. Relocation and destruction invalidate derived views. Operations that change length or character boundaries must also preserve the validity of any view they leave usable.

### Paths

`&Path` is a borrowed, bounded path view. `Path::view("assets")` creates a UTF-8 view without transcoding. Its contract excludes the NUL byte. The fallible form for an input of unknown validity remains to be named. The view carries an encoding tag. Target-native views support opaque non-NUL bytes on Unix targets and non-NUL 16-bit code units on Windows targets. The native form can preserve platform path data that has no UTF-8 spelling.

`@Path` owns growable storage in the view's encoding. Length and capacity count bytes or 16-bit code units according to that encoding. Conversion at a filesystem boundary is an explicit checked operation with a storage and capability requirement. It may use caller-provided scratch storage or a verified allocator. Paths do not normalize separators, case or components during view creation. Owner growth, destruction and representation changes follow the same view-validity rules as other heap storage.

### Maps

Local growable arrays can own inline trait values or separately allocated trait payloads, and can store borrowed descriptors. Owning existential values in maps still require generic entries and checked rehash, removal and invalidation effects. [Trait collection design](TRAIT_COLLECTIONS.md#owning-storage-design)

`Map<K, V>` is a library type with an inline descriptor for an allocator-backed hash table. `Map::new()` builds an empty descriptor without allocating. `@Map::new()` places that descriptor in owned heap storage. Insertion and table growth allocate through the responsible provider. Their Hue implementations express the allocation effects explicitly and offer a failure result when capacity is unavailable. The descriptor carries the table's release responsibility and protects the initialization of occupied entries. Its eventual cleanup destroys initialized keys and values and releases their backing storage.

An ordinary sized key is stored by value. For `Map<str, V>`, the table owns the UTF-8 bytes of each inserted key. Insertion from `&str` copies the key bytes, and lookup can use a borrowed `&str` without copying. Hashing and equality compare UTF-8 bytes. An owned key representation can later support an explicit transfer operation. Entry views are tied to the table's storage generation. Removal, replacement and relocation invalidate affected views according to their effects. Borrowed pointer keys need checked retention and lifetime contracts before support.

The public names follow storage syntax. Fixed arrays use `[T; N]`, growable arrays use `@[T]`, individual heap owners use `@T`, owned text uses `@str`, and owned paths use `@Path`. These forms cover the roles often given separate owning container names.
