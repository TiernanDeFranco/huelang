# Standard library design

Hue exposes one public namespace, `std`. The library entry is [`std/src/lib.hue`](../std/src/lib.hue), with ordinary Hue modules, declarations, imports and contracts. Core functions use the same source pipeline, type checker and Memory Checker as application functions. The same core modules are available in hosted and freestanding projects.

Standard library modules use paths relative to `std/src`. For example, `std/src/collections.hue` defines `std::collections`, and `std/src/collections/slots.hue` defines `std::collections::slots`. APIs use `pub` and shared implementation helpers use `pkg`.

## Source discovery and verification

A project that refers to `std` loads the source package automatically. Inside the package, `pkg::` starts at the library root. In application code it starts at the application root. Cross-package imports use `std::` and ordinary public visibility.

With the checkout or bundled library, the resolver loads the entry and follows active imports, qualified paths, aliases and their dependencies. For example, `use std::primitive::min_i32;` loads `lib.hue` and `primitive.hue`. Each loaded module is checked in full, even for calls in unused functions. Compiler-generated paths such as async task support and implicit primitive methods such as `.to_c()` and `.clone@()` can also add modules.

Direct library audits still visit the whole tree. A program combining std with pattern macros also uses full discovery because expansion can assemble a path after import resolution. Replacement libraries and unrecognized installations retain full discovery because they can define implicit trait implementations in arbitrary modules.

The portable compiler always uses its bundled `std/src/lib.hue`. Other builds honor an absolute `HUE_STD_PATH` override. The override accepts an entry file, a directory with `lib.hue`, or a directory with `src/lib.hue`. A directory containing both entries is ambiguous. Without an override, discovery checks `std/src/lib.hue` beside the compiler, under its parent installation directory, and under the compiler's build source root in that order. An arbitrary application directory cannot shadow the installed library.

Check the library directly with `cargo run -- check std/src/lib.hue`. Within a checking session, unchanged library ASTs, typed bodies and proofs can be reused. A different application in the same process can reuse verified std reports and reconstruct its interfaces from current source. The cache requires the same loaded library paths and exact content, verification settings and allocator policy. The library must have no calls into the application. Cached spans and function IDs are rebased to the new project. New processes read and verify their own inputs. Edits to a library body, contract or dependency go through ordinary cache validation.

Portable std proof snapshots keep independently verified functions. Trusted OS and codec declarations and functions relying on them are checked in the new project. C and Cranelift emit reachable Hue functions from the entry point, required exports and runtime roots. Reaching a standard-library foreign interface selects its C translation unit, which can contain several operations.

To audit the entire library, run `hue verify std/src/lib.hue --json` from the matching distribution root or `cargo run -- verify std/src/lib.hue --json` in the checkout. The entry must be the same file the compiler uses for `std`. File I/O and native codec wrappers rely on foreign contracts, so the overall status is `CONDITIONAL`. Inspect `verification[].summary.assumes_foreign_contracts` to find those wrappers.

An application inherits these assumptions only through the std functions it calls. For example, pure RLE decoding can stay `VERIFIED` even when the same report lists native codec wrappers. Use `hue build --deny-trusted-c` to reject trusted C at build time.

## Fast paths and their tests

Prove bounds once at the API boundary when the caller already knows them.
For example, `memory::swap_at<T>` takes both indices under `req`. The body
can perform ordinary reads and writes. Public APIs that accept uncertain
input can return an error or `None`. Keep the smallest possible native core
for operations that require it. Record the exact external contract,
including output ranges and failure behavior, and audit its callers.
Tests exercise that contract. They cannot promote it to independent proof.
Compare generated code before weakening a guarantee. The
[fixed-array measurement](../benchmarks/systems/REPORT.md) found identical
code for a proof, a local premise and an unchecked read.

For a trusted C implementation, test two distinct failure modes. Inject a
false return bound in a private copy and require the [instrumented
build](VERIFICATION_AUDIT.md) to stop before the value is used. Also
inject a wrong answer that satisfies every declared bound. An independent
model, known answer or protocol test must catch that error. Keep the same
public API in the production build. Never grant blanket trust to a generic
specialization or the rest of its module.

Use [entry element snapshots](CONTRACTS.md#slice-element-snapshots) for
values and [write limits](CONTRACTS.md#slice-write-limits) for the rows
that may change. Neither needs a runtime equality operator.

| Helper | Proven value relation | Permitted writes |
| --- | --- | --- |
| `array::get` | Return the selected entry value. | None |
| `clone::copy_at` | Preserve the source and copy it into the destination, including self-copy. | Destination only |
| `memory::swap_at` | Put each entry value in the opposite position, including equal indices. | The two selected positions |
| `collections::buffer::swap_remove` | Return the selected entry, fill its slot from the last and preserve the last. | Removal index only |
| `collections::sparse::advance_generation` | Advance an in-bounds counter after removal. Refuse a mismatch or exhaustion without writing. | None |
| `collections::sparse::next_generation` | Return exactly the next u32 or None at the maximum. | None |
| `collections::sparse::lookup` | A returned row contains the requested slot and generation. Its sparse entry points back to that row. | None |

Run `cargo test --locked --test copy_snapshots --test slice_writes --test inline_write_limits --test inline_prefix_cache`
for invalid copies, alias writes, proof reuse and the two-store reference
model. The [write tests](../tests/slice_writes.rs) also cover all 200
combinations of a nonempty window within four elements, two ordered
destinations within it and a cell to observe after the call.
They prove a generic row stays unchanged across a chain of `copy_at`,
`swap_at` and `swap_remove` calls and reject redirecting any one of
those writes to the protected row.
[Compare native code](../benchmarks/systems/REPORT.md#element-contracts)
before replacing a proof with an unchecked operation.

Run `cargo test --locked --test std_stress` for verification and audit policy.
The whole-library regression denies all unchecked reads, rejects local
trust assumptions and flags new kinds of trust boundary for review. It also
requires independent proofs for the generic range helpers, dense removal
and sparse lookup. Use an
[audit baseline](VERIFICATION_AUDIT.md#review-a-change-in-ci) to compare
specific foreign declarations and the callers that rely on them.
With native tools available, run
`cargo test --locked --test std_stress -- --include-ignored --nocapture`.
Set `HUE_TEST_PORTABLE_CLI` to a checkout-built executable staged beside
the matching std and native tools on Windows. The [runner](../tests/std_stress.rs)
builds and executes each workload in dev and release with C and Cranelift.
Counts below apply to a single execution.

| Workload | Evidence |
| --- | --- |
| [Arena](../tests/fixtures/std_stress_arena.hue) | All 4,356 request pairs in 0–65, 4,224 growth trials, alignment, byte preservation, refusal and reset invalidation. |
| [Pool](../tests/fixtures/std_stress_pool.hue) | 3,000 reuse cycles against a separate model, 24,000 successful allocations, 6,000 refusals and 12,000 stale reads. |
| [Generic prefix copy](../tests/fixtures/std_stress_copy.hue) | 100 source views over four integer types and a padded record, 705 copied elements checked. |
| [Initialized ranges](../tests/fixtures/std_stress_ranges.hue) | 1,000 combinations of source, destination and count on eight bytes, three extreme inputs, disjoint integers and padded records. Compare against a pre-copy snapshot, including unchanged elements on refusal. |
| [Element copies](../tests/fixtures/std_stress_elements.hue) | 64 ordered index pairs on an eight-element window, each with get plus copy or swap on signed integers and padded records. Check all ten cells including the two sentinels in each of 256 cases. |
| [Dense removal](../tests/fixtures/std_stress_dense.hue) | 36 length and removal-index pairs from 1 to 8 live elements. Compare the return and each surviving row to a snapshot, refill, and repeat removal on a padded record. |
| [Mixed removals](../tests/fixtures/std_stress_dense_mixed.hue) | All 4,096 ordered four-step schedules over eight slots with duplicate values. Check the removed value, refill, and compare all eight cells to a separate model after each step. Exercise a padded record too. |
| [Inline buffer](../examples/inline_buffer/) | Append, truncate, reuse a live view and remove to empty via a separate generic implementation. Exercise a second specialization with a padded record. |
| [Paired store](../examples/paired_store/) | Keep entity and component columns aligned through two standard swap-removals. Check the one-based selection against a separate vector model for all 40 length, victim and selection combinations. |
| [Stored generations](../tests/fixtures/std_stress_advance.hue) | Check 128 offset-window cases plus exhaustion. Compare every cell after a future request, success and replay. Release fault controls detect writes on refusal (85), a missing store (87) and replay (88). |
| [Generation boundaries](../tests/fixtures/std_stress_generations.hue) | Compare the first and last 256 increments with an independent step check. Require None at the maximum. Reject early retirement, wrap, repeats and unguarded overflow. |
| [Sparse lookup](../tests/fixtures/std_stress_sparse.hue) | Check 8,400 combinations of dense length, sparse width, row, slot and generation. Include empty views, wrong rows and maximum integer inputs. |
| [Store issuance](../tests/fixtures/std_stress_sparse_issue.hue) | For each of eight slots issue zero and one, skip to the top of the u32 range and permanently retire the slot. Test every other slot. Private rollback and early retirement faults exit 96 and 103. |
| [Sparse store](../examples/sparse_store/) | Remove a key, reject stale direct insertion and issue the next key from the store. A [separate model](../tests/fixtures/std_stress_sparse_store.hue) checks the removed value, stale handles and every live value in 256 four-step schedules. |
| [Surviving key](../tests/fixtures/std_stress_sparse_survival.hue) | Vary length, victim, observed key and control flow in 60 cases. Check the removed value, both affected slots and a separate live row at compile time. Read every original key at runtime, including the 32 cases that skip removal. |
| [Removal by key](../tests/fixtures/std_stress_sparse_keyed.hue) | Four slot layouts, every length from one through four and every victim. Check 80 surviving rows across 40 removals, including their exact inverse entries, generations, components and public reads. Try stale and absent keys and a colliding tail. |
| [DEFLATE](../tests/fixtures/std_stress_ffi.hue) | Compare 512 decoded bytes to an independent fixture. Reject 102 truncated prefixes, all 256 single trailing bytes and every budget from 0 through 511. Check the first byte past each budget, eight surrounding sentinels, short buffers and a round trip. Five C trust sites remain. |

The runner also builds a private copy of the pool with the generation
comparison removed from `read`. Both versions meet the scalar slot bound.
The original must exit 0. The faulty version must exit 35 on the first
stale read on both backends. This tests a property outside the current
scalar contract. The original dense removal fault wrote the removed
element back into the hole. Its indices were valid. The new value
postcondition rejects that implementation before emission. An extra store
of the last element to row zero could still satisfy all three value clauses.
`WritesOnly` rejects the store, even if the helper restores the row.
The method also proves a [write limit on its record field](CONTRACTS.md#initialized-record-fields).
A stray write in the method fails verification. The runtime controls
corrupt a row in the caller after removal or after the final refill of
schedule 4,095 (counting from zero). The model must detect both faults
with exit 1 on both release backends. This last control exercises the
end of the test, beyond the first 16,383 successful transitions.
The inline buffer passes its results to a separate test function. Its
private negative control sends the pre-refill value to that function
and must exit 2. Keep the test comparison out of the method. A check
beside the caller's proven assertion can disappear during code generation.
The paired store passes a wrong but live sparse coordinate in a private
control. Expect exit 3. The independent model also changes the final
observation after removing the selected last row. Expect exit 40.
The sparse lookup control forces generation zero in the request only.
Expect exit 21. The store control clears the final insertion's sparse
entry in the caller after 1,023 correct updates. Expect exit 22.
The surviving-key control hides an unrelated key after the final
successful last-row removal. Expect exit 23 from the public read test.
For [removal by key](CONTRACTS.md#preserving-a-key-across-removal),
check that comparing just the victim and tail slots gives exit 31.
Changing a surviving component in the last case must give exit 32.
Another control corrupts the live occupant immediately after a stale
request. Check its exact inverse, key, component and public read before
attempting a valid removal. Expect exit 32 on this fault as well.
The installed and checkout libraries remain untouched.

The [codec controls](../tests/stdlib_compression.rs) copy the wrapper,
bridge and bundled zlib sources to a private project. Returning 512
for a 511-byte destination or a 511-byte budget must trap in the
instrumented build. Accepting a trailing byte must reach the independent
test and exit 10. Partial output on failure is allowed within the budget.
The test checks only reported counts and initialized storage. It cannot
establish arbitrary C memory safety.

## Implemented source interfaces

| Module | Available operations |
| -- | -- |
| `std::primitive` | `min_i32`, `max_i32`, `nonnegative_i32`, and the `Zero` trait with an `i32` implementation |
| `std::option` | `or_i32` and `is_some_i32` over the built-in option type |
| `std::result` | `Result<T, E>` for supported Copy payloads and `WriteResult` for allocation-free writes with explicit capacity errors |
| `std::array` | Read-only slice length, guarded and optional element access, checked last index, bounded fixed-array traversal and allocation-free `sort_pair_i32` |
| `std::iter` | Cursor traits and lazy range, take, skip, zip and enumerate. [Iteration](SPEC.md#iteration) |
| `std::alloc` | Selectable hosted and refusal providers, source bump reservations, fixed buffers, and a reusable scalar pool |
| `std::memory` | [Replace, take, swap and copy prefixes of Copy values](#memory-helpers), check initialization, read or compare integers, release an `@i32`, and use `Shared<T, Mode>` and `Watch<T, Mode>` |
| `std::string` | Grow and own UTF-8 bytes with `@String`. Count legacy `&str` bytes with `len_bytes` |
| `std::string::inline` | Store UTF-8 bytes in `InlineString<N>` or the existing `InlineString32` helper |
| `std::collections::HashMap` | Own UTF-8 keys and store scalar, unit-enum, boxed or growable text values |
| `std::ffi` | Profile-aware C scalar names, C strings, and the source-defined `CRepr` trait for C-boundary conversions. [C interoperability](FFI.md) |
| `std::proof` | Generic, source-defined `InBounds` and `ReadablePrefix` predicates. [Proof contracts](CONTRACTS.md) |
| `std::math` | Inline float, signed and unsigned vectors; row-major float matrices; scalar dot products, transpose and multiplication |
| `std::clone` | Allocation-aware `Clone` for `i32`, plus allocation-free `copy_at`, `copy_slice`, `copy_within` and `clone_into_i32x3` |
| `std::collections::buffer` | Allocation-free `try_push`, `get`, `take` and `replace` over optional slots. Dense `swap_remove` over an initialized slice. |
| `std::collections::sparse` | Allocation-free [lookup](CONTRACTS.md#successful-lookups) of a generational `Key` in a zero-based sparse table and a live dense prefix. Returns `None` for a stale or invalid candidate. Pass the last issued u32 to `next_generation`. Retire the slot on None. Use `advance_generation(counters, slot, expected)` after retiring a key to compare against stored history. None also covers mismatches. [Prove replay refusal](CONTRACTS.md#advancing-a-stored-generation) by comparing the stored value to the retired generation. The caller owns the per-slot history and table identity. |
| `std::serialize` | Allocation-free `Serialize` trait and an i32 record derive |
| `std::io`, `std::bits` | Checked byte, endian integer, variable-length integer and bit-field operations over borrowed buffers. [Asset I/O](ASSET_IO.md) |
| `std::parallel` | Scoped joins, reusable pools, indexed map and zip, stable filter, fixed-block reductions and proof-checked mutable elements and chunks. [Worker pools](SCOPED_THREADS.md#worker-pools) |
| `std::thread` | Owned scalar threads and a bounded scalar request/result channel. [Standalone workers and channels](SCOPED_THREADS.md#standalone-workers-and-channels) |
| `std::task` | Native inline task states, scoped child composition, elapsed tick timers, and a monotonic manual clock. [Native async tasks](ASYNC.md) |
| `std::os` | Fallible, allocation-free monotonic nanosecond samples, Unix wall-clock milliseconds and blocking thread sleep. [Example](../examples/os_clock/) |
| `std::fs::async_io` | Bounded worker-backed reads with nonblocking polling and join-before-release cancellation. [Hosted file reads](ASYNC.md#hosted-file-reads) |
| `std::fs` | Hosted files, bounded bulk transfers, metadata and directory iteration. [Asset I/O](ASSET_IO.md) |
| `std::window` | [Win32 windows and events](WINDOWS_WINDOW.md) with explicit close, polling, blocking wait, key input and resize notifications |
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


## UTF-8 views

A `string` is a read-only address and byte length passed by value. Copying a view leaves the bytes in place. A literal has static storage. Empty text, embedded NUL and all Unicode scalar values are valid. Length counts UTF-8 bytes. Conversion to a C string has separate encoding and termination requirements.

```hue
fn checked(bytes: &[u8]) -> Option<string> {
    bytes.to_string()
}

fn main() -> i32 {
    let text: string = "é\0!";
    let bytes = text.bytes();
    if text.len() != 4 || bytes[2] != 0 { return 1; }
    0
}
```

`bytes()` exposes a read-only slice. `to_string()` checks a byte slice in place, returning `None` for malformed, truncated, overlong, surrogate or out-of-range encodings. Check a byte window again to form text from a substring. A [returned view](../examples/text_views/main.hue) retains its caller's backing identity. Known byte windows compose across calls. For unknown ranges the verifier conservatively tracks the enclosing storage. See the [memory rules](MEMORY_MODEL.md#utf-8-view-lifetimes).

Unannotated text literals infer `string`. Existing `&str` parameters and explicit `let old: &str = "…";` retain their contextual literal type. Annotate a local passed to an older `&str` API. Use `string` for new code. The legacy `@"…"` spelling is separate from growable `@String` construction.

## Fixed-capacity UTF-8 text

Use [`InlineString<N>`](../examples/inline_string/capacity.hue) for a buffer of 1 through 4096 UTF-8 bytes stored directly inside a local, array or record. Each numeric capacity is a separate concrete type. It needs no allocator. `InlineString<32>` owns space for one text value of up to 32 bytes. `[string; 32]` stores 32 views whose text lives elsewhere. Inline storage follows its enclosing value, which can itself live on the heap. The compiler generates the same checked Hue operations used by the [32-byte helper](../examples/inline_string/main.hue).

```hue
use std::string::inline::InlineString;

fn main() -> i32 {
    let made: Option<InlineString<7>> = InlineString::from("é\0😀");
    if made == None { return 1; }
    let label = made.inner();
    let text = label.as_string();
    if text.len() != 7 { return 2; }
    0
}
```

The expected type supplies the byte capacity. You can also give it explicitly with `InlineString<7>::from(text)` or `InlineString<7>::from_bytes(bytes)`. Both return `None` for overflow, and the byte constructor rejects invalid UTF-8. `as_string()` borrows the prefix in place. A copy of the inline value has its own bytes. A copy of the view still refers to the original storage.

Existing `InlineString32`, `inline_string_32` and `inline_string_32_from` remain available. To give a concrete record your own type and constructor names, use [the attribute form](../examples/inline_capacity/main.hue).

```hue
#inline_string[tiny]
struct Tiny { bytes: [u8; 7], used: usize }
```

This generates checked Hue functions `tiny(bytes)` and `tiny_from(text)` returning `Option<Tiny>`. Each copies a complete valid input or returns `None`. Capacity is 1 through 4096 bytes per record. No heap is needed. Use `capacity()`, `byte_len()`, `is_empty()` and `byte_at(index)` to inspect it. The `as_string()` method validates the initialized prefix in place and returns a zero-copy view. It returns empty text if code inside the defining module constructed an invalid record. A view of a field remains tied to that field's storage.

## Growable UTF-8 text

Import `std::string::String`. Bind the [owner](../examples/owned_string/main.hue) as `@String`. `String::new()` constructs an empty descriptor without allocating. The allocating constructors return `Option<@String>` and require an allocating context such as `@fn main()`.

| Call | Effect |
| --- | --- |
| `String::with_capacity@(n)` | Reserve exactly n bytes with length zero |
| `String::from@(text)` | Copy a validated view into independent storage |
| `String::from_bytes@(bytes)` | Validate a byte slice and copy on success |
| `owner.as_string()` | Borrow the initialized bytes without allocating |
| `owner.len()`, `owner.capacity()` | Read byte counts |
| `if !owner.try_append@(text) { return 1; }` | Append to a mutable local or nested field and branch on the result |

Append uses spare space first. Growth copies the existing bytes and suffix before releasing old storage, including when the suffix aliases the owner. Refusal or overflow preserves the old length, capacity and contents. An owner transfers its release obligation on move. Scope exit or explicit `~owner;` releases the allocation once. See the [custom slot provider](../examples/owned_string/custom_allocator.hue).

A function taking ownership of a heap value cannot also take borrowed pointers or text views in the same signature. Use a borrowing call and an ownership transfer in separate steps. Both native backends support [nested owning records](../examples/owning_records/main.hue), including optional owners and ownership transfer through function arguments and results. Move or destroy the entire record. A method such as `catalog.label.name.try_append@("!")` updates only the selected field. Moving a record ends views into its old inline storage. [Combined example](../examples/hash_map/inline_records.hue)

## Static string-key maps

```hue
enum Keyword { Function, Let, Return }
#static_map[Keyword, ("fn", Keyword::Function), ("let", Keyword::Let), ("return", Keyword::Return)]
struct Keywords { marker: bool }

fn lookup(input: string) -> Option<Keyword> {
    let keywords = Keywords { marker: false };
    keywords.get(input)
}
```

The [record](../examples/static_map/main.hue) supplies `get(string)`, `get_bytes(&[u8])` and `key_count()` with the record's visibility. Migrate byte-slice callers to `get_bytes`. Both lookups compare exact bytes, including interior NUL. No normalization occurs. An arbitrary unmatched byte slice returns `None`. The marker value does not affect the key set. Static lookup is allocation-free and works in freestanding builds.

The builder accepts up to 32 distinct decoded literal keys, each at most 32 UTF-8 bytes, with scalar literals or concrete unit-enum values. It groups by byte length. For at least four keys of one length it greedily selects distinguishing byte positions and tries up to 96 deterministic combinations of factor and modulus. A [collision-free plan](../examples/static_hash/main.hue) dispatches through a balanced tree and checks the full candidate at each leaf. Small groups and exhausted searches use direct comparisons.

Run `cargo test --lib static_map_dispatch_cost -- --nocapture` to compare generated Hue body sizes and candidate counts for five-byte keys starting at `key00`. For two and three keys, direct comparisons take 268 and 402 bytes against 360 and 520 for hashing. At four keys, 680 bytes of hashed dispatch versus 536 linear reduce the worst case from four candidates to one. At 32 keys two byte probes select one candidate. These counts measure generated source and comparison bounds. Native timing depends on the backend and inputs.

## Growable string-key maps

Use a named local or a field of one. A map starts empty without allocating. Its inline descriptor owns its storage, including independent copies of all inserted UTF-8 keys. `len()` counts entries and `contains_key(key)` tests membership.

```hue
use std::collections::HashMap;
use std::string::String;

@fn main() -> i32 {
    let mut names: HashMap<@String> = HashMap::new();
    let made = String::from@("green");
    if made == None { return 1; }
    if !names.try_insert@("fern", made.inner()) { return 2; }
    let view = names.get("fern") ?? "";
    if view.len() != 5 { return 3; }
    let removed = names.remove("fern");
    if removed == None { return 4; }
    let owner = removed.inner();
    ~names;
    if owner.len() != 5 { return 5; }
    0
}
```

| Value type | `get(key)` | `remove(key)` |
| --- | --- | --- |
| Copy scalar or concrete unit enum up to 8 bytes | Optional copy of the value | Optional value |
| `@T` with a supported self-contained Copy payload | `Option<T>` containing a copy of the pointee | `Option<@T>` transferring the box |
| `@String` | `Option<string>` borrowing the map's text | `Option<@String>` transferring the buffer |

**`try_insert@(key, value)` consumes an owned value on both outcomes.** On success an update releases the previous owner and reuses the key. A failed insert releases the incoming owner and temporary storage while preserving the entries. An old map text view is usable on a directly checked insertion failure path. Reacquire views after successful insertion, possible removal or other mutation. [Owned values example](../examples/hash_map/owners.hue)

Static maps on hosted targets and [freestanding targets with a root slot provider](../examples/hash_map/slot_firmware.hue) supply `to_hash_map@()` returning `Option<HashMap<V>>`. Conversion inserts each entry into an independent table. Any failed insert releases the partial table and returns `None`. Changing the result leaves static lookup unchanged.

Both storage modes use FNV-1a and exact byte comparisons. The [hosted heap table](../examples/hash_map/main.hue) grows by moving entries into a larger array. It uses linear probing and backward-shift deletion. A [custom fixed-slot provider](../examples/hash_map/custom_allocator.hue) supplies a directory of eight chains and one node per entry. The node holds up to eight key bytes inline. Longer keys use blocks of 56 bytes. Each request fits the existing 64-byte slot limit. The directory's issuing pool backs growth, even when called under another custom selector. `Refuse` prevents new storage requests. Existing keys can still be updated. Value allocations retain their own issuers.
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

### Copying initialized elements

Use [`std::clone`](../std/src/clone.hue) for generic typed copies. All
three helpers use `T: Copy`, with no allocation or user-defined clone call.

* `copy_at(items, from, to)` requires both indices in bounds.
* `copy_slice(src, dst)` requires equal lengths and disjoint initialized
  views. Even two windows of one array qualify when the caller proves
  separation. For a fresh destination use `std::memory::copy_prefix`.
* `copy_within(items, from, to, count)` returns false before any write
  if either range is invalid. Starts may equal the slice length only for
  an empty copy. It checks starts before forming suffixes and compares
  count with each suffix length, avoiding overflowing endpoint sums.
  Equal positions and empty copies succeed immediately. A move to a higher
  index runs backwards to preserve overlapping input.

```hue
use std::clone::{copy_slice, copy_within};

fn shift() -> bool {
    let mut items = [1, 2, 3, 4];
    copy_slice(items[0..2], items[2..4]);
    copy_within(&mut items, 0, 1, 3)
}
```

The [loop proofs](SYMBOLIC_LOOPS.md#moving-initialized-ranges) cover access
bounds and arithmetic. The [native tests](#fast-paths-and-their-tests)
compare actual outputs with the original inputs.

### Proposed extensions

1. **Typed zero in Hue.** Construct a known valid zero, as `std::primitive::Zero` does for `i32`. Add typed fills only where that value is defined. A Copy bound alone cannot justify clearing an arbitrary representation.
2. **Scalar bits in the compiler.** Hue source has no `f32` ↔ `u32` bit cast. Dedicated value intrinsics would need exact 32-bit round trips on both backends, including signed zero, subnormals, infinities and NaN payloads. Keep byte order in the I/O layer. Exclude pointers, owners, padding and types with invalid bit patterns. No generic safe size-based transmute or new raw escape hatch is provided. Foreign representation assumptions remain explicit [trusted contracts](FFI.md).

## Array storage and shared slice APIs

`std::array::get<T: Copy>` uses a bounds precondition. `try_get<T: Copy>` handles a dynamic index and returns `Option<T>`. Both verified Hue functions accept ordinary slices from fixed arrays, data-stack arrays and heap arrays. Bounded growth remains a compiler-understood operation. [Data-stack arrays](DATA_STACKS.md)

## Fixed-capacity buffers

The [Hue-source buffer functions](../std/src/collections/buffer.hue) accept borrowed slices of `Option<T>` with `T: Copy`. The compiler infers `T` from the supplied storage. Callers choose the array capacity and keep the logical length. `try_push` returns the new length on success and `None` on a full buffer or occupied slot. `get` returns a copy of the payload, or `None` for an empty or out-of-range slot. `take` clears an occupied slot and returns the prior value. `replace` requires a valid index and stores a new value, returning the prior option. All four functions are allocation-free and check on freestanding targets. [Integer and record example](../examples/valid/buffer_edit.hue)

For dense storage, declare [an initialized prefix](RECORD_INVARIANTS.md#initialized-inline-prefixes)
over a fixed inline array. Pass just that live slice to
`std::collections::buffer::swap_remove`. The caller proves
`index < live.len()`. The helper returns a copy of the selected element
and writes the final live element into its place. The caller shortens the
logical length by one. Any existing view still spans its original storage.
The old tail remains initialized with its previous value. Removing the last element works even
when it is the only element. This takes constant time for fixed-size
elements, needs no allocator and can change iteration order. See
[the generic buffer implementation](../examples/inline_buffer/ops.hue).
Its append publishes a supplied Copy value at the entry length. Its
removal publishes the returned entry value and the old last value at
the selected index if that index survives the shrink.
Declaring a user-defined buffer for arbitrary capacity parameters still
requires capacity-generic record bodies.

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
| Platform-independent | Scalar helpers, optional helpers, slice and inline-array algorithms, read-only memory operations, checked Copy updates, UTF-8 length and static trait calls | Generic algorithms and richer proof and lifetime contracts |
| Allocator-backed | Fallible scalar and fixed-aggregate allocation, growable arrays, owned text, string-key maps, named fixed-slot pools and scoped provider selection | Runtime-created owning providers and arbitrary owned map values |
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

## Path design

`&Path` is a borrowed, bounded path view. `Path::view("assets")` creates a UTF-8 view without transcoding. Its contract excludes the NUL byte. The fallible form for an input of unknown validity remains to be named. The view carries an encoding tag. Target-native views support opaque non-NUL bytes on Unix targets and non-NUL 16-bit code units on Windows targets. The native form can preserve platform path data that has no UTF-8 spelling.

`@Path` owns growable storage in the view's encoding. Length and capacity count bytes or 16-bit code units according to that encoding. Conversion at a filesystem boundary is an explicit checked operation with a storage and capability requirement. It may use caller-provided scratch storage or a verified allocator. Paths do not normalize separators, case or components during view creation. Owner growth, destruction and representation changes follow the same view-validity rules as other heap storage.

## Future map types

The general `Map<K, V>` declaration remains a placeholder. Support for arbitrary owned values requires checked destruction, relocation and entry lifetimes. See [trait collection design](TRAIT_COLLECTIONS.md#owning-storage-design). Use [HashMap<V>](#growable-string-key-maps) for supported string-key tables.
