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
| [Arena](../tests/fixtures/std_stress_arena.hue) | All 4,356 request pairs in 0â€“65, 4,224 growth trials, alignment, byte preservation, refusal and reset invalidation. |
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
| `std::simd` | Explicit portable floating-point and integer SIMD with 1–64 lanes, separate from arrays and auto-vectorized loops. |
| `std::clone` | Allocation-aware `Clone` for `i32`, plus allocation-free `copy_at`, `copy_slice`, `copy_within` and `clone_into_i32x3` |
| `std::collections::buffer` | Allocation-free `try_push`, `get`, `take` and `replace` over optional slots. Dense `swap_remove` over an initialized slice. |
| `std::collections::sparse` | Allocation-free [lookup](CONTRACTS.md#successful-lookups) of a generational `Key` in a zero-based sparse table and a live dense prefix. Returns `None` for a stale or invalid candidate. Pass the last issued u32 to `next_generation`. Retire the slot on None. Use `advance_generation(counters, slot, expected)` after retiring a key to compare against stored history. None also covers mismatches. [Prove replay refusal](CONTRACTS.md#advancing-a-stored-generation) by comparing the stored value to the retired generation. The caller owns the per-slot history and table identity. |
| `std::serialize` | Allocation-free `Serialize` trait and an i32 record derive |
| `std::io`, `std::bits` | Checked byte, endian integer, variable-length integer and bit-field operations over borrowed buffers. [Asset I/O](ASSET_IO.md) |
| `std::parallel` | Scoped joins, reusable pools, indexed map and zip, stable filter, fixed-block reductions and proof-checked mutable elements and chunks. [Worker pools](SCOPED_THREADS.md#worker-pools) |
| `std::thread` | Target-selected owned scalar jobs (`ThreadJobs`); hosted bounded scalar request/result channel and named worker registry. [Standalone workers and channels](SCOPED_THREADS.md#standalone-workers-and-channels) |
| `std::task` | Native inline task states, scoped child composition, elapsed tick timers, and a monotonic manual clock. [Native async tasks](ASYNC.md) |
| `std::random` | Seeded allocation-free SplitMix64, explicit full-width integer samples and bounded rejection sampling. [Example](../examples/random/) |
| `std::time` | Freestanding nanosecond durations and distinct monotonic/UTC time values; checked arithmetic and conversions. [Example](../examples/time_values/) |
| `std::time::clock` | Hosted monotonic and UTC samples, rounded-up portable blocking sleep. [Example](../examples/time_clock/) |
| `std::os` | Fallible, allocation-free selected Clock adapters for monotonic nanoseconds, Unix wall-clock milliseconds and blocking thread sleep; legacy elapsed-seconds C conversion requires a supported host. [Example](../examples/os_clock/) |
| `std::fs::async_io` | Bounded worker-backed reads with nonblocking polling and join-before-release cancellation. [Hosted file reads](ASYNC.md#hosted-file-reads) |
| `std::fs` | Hosted files, bounded bulk transfers, metadata and directory iteration. [Asset I/O](ASSET_IO.md) |
| `std::window` | [Windows, X11 and Cocoa window providers](WINDOWS_WINDOW.md), explicit lifecycle, keyboard/pointer/focus events and window-scoped state |
| `std::net` | [Hosted IPv4/IPv6 TCP/UDP](NETWORKING.md), scoped resources, bounded transfers, streaming timeouts, readiness and nonblocking modes |
| `std::compress` | Verified RLE runs and short LZ4 literal blocks, plus bounded buffered and streaming Zstandard and raw DEFLATE. [Asset I/O](ASSET_IO.md) |
| `std::collections` | `SlotMap<T; N>` and `SlotKey` for inline, generation-checked storage |
| `std::collections::slots` | Four inline optional integers with allocation-free insertion, lookup and removal |

For example, `array::get<T: Copy>(items, index)` exposes the caller obligation `index < items.len()` and proves the result is an exact copy of the entry value at that index through `CopiedFrom(result, old(items[index]))`. It works with any Copy element, without requiring a runtime equality operator; for integers the proof also preserves equality to the selected element at a variable index. `array::try_get` keeps the check inside the callee and returns `None` on an invalid index. The implemented helpers do not allocate or require an OS. `std::math::x` and `y` prove their results equal the selected coordinate in the supplied view. The modular checker supports two writable Copy slices when the caller proves a full-extent `Disjoint` requirement.

```hue
#[target(freestanding)]
use std::array::get;
use std::memory::read_i32;

fn sample() -> i32 {
    let values = [10, 20, 30];
    let selected = get(&values, 1);
    read_i32(&selected)
}
```

The planned names `std::collections::Map` and `std::path::Path` are opaque source declarations. They have no layout or operations in this phase. `std::memory::Allocator`, `std::marker::Copy` and `std::ops::Drop` are source trait identities reserved for future compiler integration. The frontend rejects custom Allocator and Drop implementations until their compiler integration is available. Built-in cleanup and source helpers that consume an owner can release storage in ordinary `fn` bodies. The source `std::syntax` module declares procedural signature types and supports the bounded record attribute evaluator.

### Fixed-size math

Import float vectors `Vec2`, `Vec3` and `Vec4`, or use `IVec2/3/4` and `UVec2/3/4` for signed and unsigned 32-bit integer components. The old `Vec2i` and its coordinate helpers still work unchanged; it remains a distinct legacy record. Integer vectors are storage types in this slice and gain no implicit wrapping or saturation.

`Mat2`, `Mat3` and `Mat4` store rows as `r0`, `r1`, etc. `mul_vecN(m, v)` treats `v` as a column vector. `mul_matN(a, b)` computes `a Ãƒâ€” b`, so for column vectors it applies `b` first. `transposeN` and `dotN` use the same dimension suffix (`N` is 2, 3 or 4). Float vectors also have component-wise `addN`, `subN` and `hadamardN` helpers. For a runnable sample, see [std_math.hue](../examples/valid/std_math.hue).

These are portable, allocation-free Hue records, not compiler primitives. Their fields don't imply special SIMD alignment, a vector register representation, or a fixed C ABI.

### Structural facts, implementations and derives

The [trait policy example](../examples/trait_policy/main.hue) uses one record with a logical value and a cache flag. An exact copy preserves the flag, an independent clone resets it, serialization omits it, and a C consumer sees only the logical integer. These are separate decisions.

| Question | Who decides? | Example |
| --- | --- | --- |
| Can this value be duplicated without transferring an owner? | The verifier checks the supported structural `Copy` bound. No derive is necessary. | [`copy_at<T: Copy>`](../std/src/clone.hue) snapshots the source before writing, so equal indices work. Both indices still need a bounds proof. |
| How do I construct an independent value? | An explicit [`Clone`](../std/src/clone.hue) implementation chooses the policy. | `Clone::Sample::clone@(&original)` selects the record implementation. The trait allows allocation, even if this body does not allocate. |
| How does a value cross a C interface? | A [`CRepr`](../std/src/ffi.hue) implementation defines the representation and conversions. | Implement the leaf once. The generic `Option<T>` implementation uses `T::Repr` and its conversions, so `Option<Sample>` needs no new helper type. |
| Should a record have the standard word encoding? | The author opts into [`#[derive(Serialize)]`](METAPROGRAMMING.md) or writes an implementation. | Retained fields must resolve to `i32`. Skipped fields remain part of the record. |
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
    let text: string = "Ã©\0!";
    let bytes = text.bytes();
    if text.len() != 4 || bytes[2] != 0 { return 1; }
    0
}
```

`bytes()` exposes a read-only slice. `to_string()` checks a byte slice in place, returning `None` for malformed, truncated, overlong, surrogate or out-of-range encodings. Check a byte window again to form text from a substring. A [returned view](../examples/text_views/main.hue) retains its caller's backing identity. Known byte windows compose across calls. For unknown ranges the verifier conservatively tracks the enclosing storage. See the [memory rules](MEMORY_MODEL.md#utf-8-view-lifetimes).

Unannotated text literals infer `string`. Existing `&str` parameters and explicit `let old: &str = "â€¦";` retain their contextual literal type. Annotate a local passed to an older `&str` API. Use `string` for new code. The legacy `@"â€¦"` spelling is separate from growable `@String` construction.

## Unicode scalar iteration and encoding

`std::string::utf8::decode(bytes, offset)` reads one scalar from any byte slice. `next(text, offset)` is the same operation for a validated `string`; `CompactString::next_scalar(offset)` works on either storage representation without cloning or revalidating the whole inline prefix. A `ScalarStep` gives the decoded `u32` Unicode scalar, the next byte offset, and `DecodeKind::Scalar`, `End`, or `Invalid`. Mid-sequence offsets, truncated or overlong encodings, surrogates and values above U+10FFFF are rejected. An invalid offset inside the input does not advance; offsets beyond the end clamp the reported offset to the end. The raw decoder proves the in-bounds result, forward progress for successful decoding, and scalar range. The text wrapper exposes the in-bounds result. `encode(scalar)` returns `Option<Encoding>` with a four-byte inline buffer and initialized length from one through four, rejecting non-scalars. These APIs are allocation-free and do not count grapheme clusters.

## Fixed-capacity UTF-8 text

Use [`InlineString<N>`](../examples/inline_string/capacity.hue) for a buffer of 1 through 4096 UTF-8 bytes stored directly inside a local, array or record. Each numeric capacity is a separate concrete type. It needs no allocator. `InlineString<32>` owns space for one text value of up to 32 bytes. `[string; 32]` stores 32 views whose text lives elsewhere. Inline storage follows its enclosing value, which can itself live on the heap. The compiler generates the same checked Hue operations used by the [32-byte helper](../examples/inline_string/main.hue).

```hue
use std::string::inline::InlineString;

fn main() -> i32 {
    let made: Option<InlineString<7>> = InlineString::from("Ã©\0ðŸ˜€");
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
#[inline_string(tiny)]
struct Tiny { bytes: [u8; 7], used: usize }
```

This generates checked Hue functions `tiny(bytes)` and `tiny_from(text)` returning `Option<Tiny>`. Each copies a complete valid input or returns `None`. Capacity is 1 through 4096 bytes per record. No heap is needed. Use `capacity()`, `byte_len()`, `is_empty()` and `byte_at(index)` to inspect it. The `as_string()` method validates the initialized prefix in place and returns a zero-copy view. It returns empty text if code inside the defining module constructed an invalid record. A view of a field remains tied to that field's storage.

## Independently owned slice copies

`try_copy_slice@(source)` infers the initialized slice's closed Copy element
type and returns `Option<@[T]>`. It allocates exactly the required element bytes
once and bulk copies; an empty source succeeds without allocation. The result
does not share storage with the source. Allocation refusal returns `None`
without changing the input. The selected fixed-slot provider is honored; in
a Refuse scope only an empty copy succeeds. No pointer-bearing or owning
element is silently duplicated.

```hue
@fn snapshot(source: &[u32]) -> Option<@[u32]> {
    try_copy_slice@(source)
}

@fn filled(count: usize, element: u32) -> Option<@[u32]> {
    try_filled_array@(count, element)
}
```

The filled form evaluates a Copy initializer once and creates exactly the requested initialized elements with one allocation (none for zero length). It also honors the selected allocator and refuses failure without exposing partially initialized storage.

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

An ownership-taking function cannot also accept arbitrary borrowed or raw pointers. A validated immutable `string` argument is permitted only when the caller proves it independent of transferred backing storage; literal text qualifies. Views into moved inline storage or transferred allocations are rejected. Both native backends support [nested owning records](../examples/owning_records/main.hue), including optional owners and ownership transfer through function arguments and results. Move or destroy the entire record. A method such as `catalog.label.name.try_append@("!")` updates only the selected field. Moving a record ends views into its old inline storage. [Combined example](../examples/hash_map/inline_records.hue)

## Compact UTF-8 text

`std::string::compact::CompactString` stores up to 23 UTF-8 bytes inline and falls back to a uniquely owned growable string only for longer input. Its native x64 layout is 32 bytes: the shared inline/heap payload occupies 24 bytes and the tag/alignment occupies 8. This is a move-only value, not a fixed-capacity string and not a second simultaneously allocated buffer.

```hue
use std::string::compact::{CompactString, compact_empty, compact_string, compact_string_from_bytes};

@fn main() -> i32 {
    let made = compact_string@("pool");
    if made == None { return 1; }
    let name = made.inner();
    if !name.is_inline() || name.len() != 4 { return 2; }
    if (name.byte_at(0) ?? 0) != 112 { return 3; }
    0
}
```

`compact_empty()` is allocation-free. `compact_string@(text)` copies a validated string view; `compact_string_from_bytes@(bytes)` validates UTF-8 before copying and returns `None` for invalid input or allocation refusal. The constructors require an allocating context because a long input can allocate; no allocator call occurs for inputs of 23 bytes or fewer. `len()`, `is_inline()` and `byte_at(index)` borrow the value; out-of-range byte access returns `None`. The representation variants are restricted to the standard library package. Moving or dropping the value retains the active variant's unique cleanup obligation. `as_string()` returns a borrowed UTF-8 view without allocation; the inline arm validates its prefix in place, and the verifier retains the whole owning enum lifetime across calls. Moving, dropping or replacing the owner invalidates that view. `compact_append@(owner, suffix)` consumes the owner and returns a `CompactAppend { value, appended }` transaction. Check `appended`, then move its sole owning `value` field out to continue using the result. Refusal returns the original. Direct in-place mutable-borrow append is not yet exposed. See [native allocation and boundary example](../examples/compact_string/main.hue).

Use `next_byte(offset)` for sequential byte traversal and `next_scalar(offset)` for Unicode scalar traversal. A `ByteStep { byte: Option<u8>, next: usize }` returns one unsigned byte (including zero) and the next offset, or `None` and the byte length when at or beyond the end. Both methods read the occupied inline prefix or existing heap buffer directly, allocate nothing, and return values rather than escaping storage references. Scalar iteration decodes only the requested sequence instead of calling `as_string()` to revalidate every inline byte at each step. The length guard on private inline storage and the full validation in `as_string()` remain.

```hue
let first = name.next_scalar(0);
let second = name.next_scalar(first.next);
let byte = name.next_byte(0);
```

```hue
let updated = compact_append@(name, " ball");
let appended = updated.appended;
let name = updated.value; // consumes the whole result wrapper
```

The suffix must be independently stored; passing a view into the transferred owner is rejected. Inline append never allocates, promotion reserves the complete resulting byte count, and an existing heap owner uses the ordinary growable-string capacity policy. [Append example](../examples/compact_string/append.hue).

## Static string-key maps

```hue
enum Keyword { Function, Let, Return }
#[static_map(Keyword, ("fn", Keyword::Function), ("let", Keyword::Let), ("return", Keyword::Return))]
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
2. **Scalar bits in the compiler.** Hue source has no `f32` â†” `u32` bit cast. Dedicated value intrinsics would need exact 32-bit round trips on both backends, including signed zero, subnormals, infinities and NaN payloads. Keep byte order in the I/O layer. Exclude pointers, owners, padding and types with invalid bit patterns. No generic safe size-based transmute or new raw escape hatch is provided. Foreign representation assumptions remain explicit [trusted contracts](FFI.md).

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

`std::alloc::Heap` and `std::alloc::Refuse` are built-in selectable providers. The hosted default is `Heap`. A custom root can select a checked fixed-slot policy and choose other named static pools in module and block scopes. These pools support the fallible ownership subset and cannot be mixed with hosted `Heap`. The `#[allocator(provider)]` directive sets the selection. Direct allocating calls inherit the caller's choice when their definitions do not select another one. Provider selection is part of native specialization. The owner's release responsibility follows its issuing provider. [Provider selection](ALLOCATOR_SELECTION.md)

`std::alloc::Allocator` is an ordinary source trait for bounded reservations in initialized existing storage. `Arena` and `StackArena` expose a legacy 64-byte inline bump region; `InlineArena<N>` provides generic aligned inline capacity with fallible reserve/grow/reset. `Pool` reuses initialized scalar slots with generation-checked leases. `FixedBuffer` reserves from caller-owned bytes. Ordinary structs can implement the reservation trait and must satisfy its range and effect contracts. These operations can run without an operating system or heap provider. [Manual storage API and custom implementation](MANUAL_STORAGE.md)

Reservations and leases are checked coordinates. They do not carry raw address authority, original-provider identity or unique release responsibility. The backing stays with the supplied arena, pool or slice. Source code models reset and release with explicit generation checks. Promoting a reservation made by these APIs to an `@T` owner requires a wider identity and lifetime model. The separate named fixed-slot adapter issues owners from compiler-reserved backing.

### Owning provider interface under design

A general provider needs to issue an independently verified, unforgeable region token recording provider identity, storage identity, alignment, extent and initialization. Allocation starts with uninitialized bytes. Logical release ends that token's lifetime and all derived views, including when an arena retains the physical backing. Recoverable resize needs to retain the old token and valid views on failure. Successful relocation requires new identity, preservation of the initialized prefix, and release through the original provider. Runtime-selected ownership and custom `Drop` need the same rules. The old `std::memory::Allocator` identity is still reserved for owning provider integration.

## JSON tokenization

`std::json::next(text: string, offset: usize) -> Token` scans JSON whitespace and returns a token kind and half-open byte offsets in the original validated UTF-8 text, without allocation or copying. Token kinds cover punctuation, strings, numbers, true/false/null, end and invalid. The lexer checks leading zero rules, fraction/exponent digits, literal boundaries, escapes and four-digit hexadecimal escapes. It rejects unescaped control bytes and unterminated strings. Offsets are proved ordered and in bounds; use `token.end` on the next call, stopping on End or Invalid. The current pure module accepts up to 4096 bytes per input. The string token includes quotes; the lexer does not decode escapes or enforce surrogate pairing. `std::json::validate(text: string) -> Validation` checks one complete document using an inline 64-frame stack: object key/colon/comma and array comma rules, matching delimiters, exactly one top-level value, and no trailing tokens. It returns `Valid`, `Invalid`, `DepthExceeded`, or `TooLong`, with an in-bounds byte offset. The same 4096-byte input limit applies. `parse_i64(text: string)` and `parse_u64(text: string)` decode exact integer lexemes into `Option<i64>` or `Option<u64>`. They accept the full integer ranges, refuse overflow, leading zeros, fractions, exponents, whitespace and invalid signs, and never allocate. Signed decoding accepts negative zero. `std::json::strings::decode(input: &[u8], out: &mut [u8]) -> Decoded` validates UTF-8 and decodes a complete quoted string into caller storage. Input and output must be disjoint, proved from their full extents. The first pass measures and validates before the second pass writes; `Invalid`, `TooLong`, and `CapacityExceeded` leave output unchanged, with required bytes reported for capacity refusal. Standard escapes and paired UTF-16 surrogate escapes become UTF-8, unpaired surrogates and malformed input refuse, and no NUL terminator is added. Raw unescaped bytes are preserved. The bound is 4096 input bytes. Floating conversion, duplicate-key policy and typed serialization remain separate work. See `examples/json_lexer` and `examples/json_document` for native differential coverage.

## Lexical paths

`std::path::split(bytes, Style::Posix)` or `Style::Windows` returns `Option<Parts>`, with byte offsets into the original input. It allocates nothing, performs no filesystem calls, and never normalizes names or dot components. The current verified implementation accepts up to 4096 bytes, rejects NUL, incomplete UNC roots and Windows device prefixes, and distinguishes relative, POSIX-rooted, drive-absolute, drive-relative, Windows-rooted and UNC paths. Use `root_end`, `parent_end`, `name_start..name_end`, `name_start..stem_end`, and `extension_start..name_end`; a missing extension has start equal to end. Trailing separators are ignored for filename purposes. A leading dot alone or trailing dot is not an extension. Caller code should check the offsets against the actual input before slicing; record ordering invariants are verified, but the current Option-return contract cannot express a bound on its record payload against another argument. This is lexical parsing only, not a path validation, security or normalization API. Native Windows UTF-16 conversion and owned path storage are separate work. See `examples/path_lexical` for POSIX/Windows-style differential cases, including 4096-byte paths.

`std::path::join_relative(base, child, out, style)` writes a lexical composition into caller-owned storage. It accepts only a relative child; a rooted or drive-qualified child is refused rather than silently replacing the base. Empty components copy the other component unchanged, Windows `C:` plus `name` retains drive-relative form `C:name`, and the appended separator is `/` or `\` for the selected style. Existing separators, opaque bytes and dot components are preserved. It validates NUL and malformed roots, limits the complete output to 4096 bytes, and returns `Joined { kind, bytes, required }`. Capacity refusal reports the exact required count without touching the output. The input views may alias each other; two full-extent `Disjoint` obligations separate them from the writable destination. This is lexical composition, not normalization, containment or protection from path traversal.

## Path design (planned owned/native views)

`&Path` is a borrowed, bounded path view. `Path::view("assets")` creates a UTF-8 view without transcoding. Its contract excludes the NUL byte. The fallible form for an input of unknown validity remains to be named. The view carries an encoding tag. Target-native views support opaque non-NUL bytes on Unix targets and non-NUL 16-bit code units on Windows targets. The native form can preserve platform path data that has no UTF-8 spelling.

`@Path` owns growable storage in the view's encoding. Length and capacity count bytes or 16-bit code units according to that encoding. Conversion at a filesystem boundary is an explicit checked operation with a storage and capability requirement. It may use caller-provided scratch storage or a verified allocator. Paths do not normalize separators, case or components during view creation. Owner growth, destruction and representation changes follow the same view-validity rules as other heap storage.

## Growable columnar maps

`std::collections::Map<K,V>` is a generic owning hash map with contiguous live key and value columns, plus a separate bucket index. Keys implement `MapKey` with stable equality and hashing; both key and value must currently be self-contained Copy types. Empty maps allocate nothing; `try_insert@` is explicitly fallible and grows geometrically. Removal uses a dense swap, so iteration order is not guaranteed. Views do not allocate or copy values; reacquire them following mutation.

```hue
use std::collections::{Map, MapChange};

@fn example() -> i32 {
    let scores = Map::<u64,i32>::new();
    let MapChange{map:scores,ok} = scores.try_insert@(7,42);
    if !ok { return 1; }
    let values = scores.values_view();
    if values.len()!=1 || values[0]!=42 { return 2; }
    0
}
```

`remove` returns a MapRemoved with the preserved map and previous Option. Returning the owner is the current explicit transaction API; future general mutable-owner receiver support can streamline this without dynamic checks. The initial implementation caps capacity at 1,048,576 entries and uses three allocations on growth; failed growth returns the previous map, unchanged. Copy keys and values only; arbitrary owning payloads and string keys remain future work for this generic storage. Existing [HashMap<V>](#growable-string-key-maps) supports owned UTF-8 keys. The root reexports the generic type and its transaction results. Its rehash methods specialize only for instantiated key/value types, so unrelated programs do not verify every concrete key implementation.



### Derive a typed map key

Custom records can use the source-defined `#[derive(MapKey)]` macro. Every field must implement `MapKey`; nested derived records work. The generated methods hash and compare typed fields in declaration order, never padding bytes or pointer identity. No reflection table, dynamic dispatch, or heap allocation is inserted.

```hue
use std::collections::{MapKey,FixedSet};

#[derive(MapKey)]
struct NodeKey { scene:u64, node:u32 }

fn example()->bool {
    let key=NodeKey{scene:4,node:17};
    let mut visited=FixedSet::<NodeKey;64>::new(key);
    visited.insert(key) && visited.contains(key)
}
```

This derive is normal Hue metaprogramming in `std::collections::key`, using `for_fields` and quotation to generate an ordinary trait implementation. It does not require a compiler-specific hashing rule. A field without a key policy or an overlapping manual implementation is rejected. Supply your own `impl MapKey` when the desired equality differs from equality of every field.


## Growable typed sets

`std::collections::Set<K>` is a generic owning membership set with a dense key column and a separate bucket index. It requires self-contained Copy keys implementing `MapKey`; no value column or dummy value type is stored. Empty instances allocate nothing, growth is explicitly fallible, and duplicates do not allocate or add entries. Two backing arrays are allocated per growth instead of a map's three. At capacity N with u64 keys on a 64-bit target, the backing payload is 24N bytes (8N keys + 16N bucket indices), excluding allocator headers.

```hue
use std::collections::{Set,SetChange,SetRemoved};

@fn example()->i32 {
    let visited=Set::<u64>::new();
    let SetChange{set:visited,ok}=visited.try_insert@(42);
    if !ok { return 1; }
    if !visited.contains(42) { return 2; }
    let SetRemoved{set:visited,removed}=visited.remove(42);
    if !removed || !visited.is_empty(){return 3;}
    0
}
```

`keys()` is a zero-copy live-prefix view. Removal swaps the last key into the hole; iteration order is not guaranteed. Reacquire a view after transferring/mutating the owner. The current capacity bound is 1,048,576 entries. Failed growth returns the intact original set.



### Allocation-free fixed sets

Use `std::collections::FixedSet<K;N>` when the maximum membership count is known. It keeps keys, tags and both index columns inline, with no heap allocation or dummy values. `N` must be a positive compile-time capacity. A Copy key implementing `MapKey` supplies the initial unused-slot fill value; it is not inserted automatically.

```hue
use std::collections::FixedSet;

fn example()->bool {
    let mut visited=FixedSet::<u64;64>::new(0);
    if !visited.insert(42) {return false;}
    visited.contains(42)
}
```

`insert` returns false only when no room remains for a new key; duplicates succeed without increasing length. `remove` returns whether a key existed, `keys()` exposes the live prefix, and `clear` empties the set. The same generic code works in freestanding builds. A fixed set never resizes or silently falls back to the heap.


## Explicit portable SIMD

`std::simd::Simd<T; N>` is a distinct, allocation-free Copy vector type.
Supported lane counts are 1 through 64, including odd counts, for f32, f64, and 8-, 16-, 32-, or 64-bit signed and unsigned integers. Alignment is the next power of two of lane payload up to 16 bytes; storage size is rounded to that alignment. Native 128-, 256-, and 512-bit shapes remain 16-byte aligned. A vector may have padding not present in its source array; conversions access exactly the lane payload. `N` follows Hue's existing compile-time
capacity syntax. The compiler rejects mismatched or unsupported lane shapes.

```hue
use std::simd::Simd;

fn scale(values: [f32; 4], factor: f32) -> [f32; 4] {
    let v: Simd<f32; 4> = Simd::from_array(values);
    let f: Simd<f32; 4> = Simd::splat(factor);
    Simd::to_array(v * f)
}
```

Add, subtract, multiply and divide on floating-point vectors are lane-wise strict floating-point operations. Integer vectors use `Simd::wrapping_add`, `wrapping_sub`, `wrapping_mul`, `bit_and`, `bit_or` and `bit_xor` with explicit modulo lane-width behavior. Ordinary integer vector arithmetic operators are rejected; scalar Hue’s verified integer semantics remain unchanged. There is no reassociation or implicit fast math. Array
conversion copies the lane values, not a reference; it does not require the
original array to be 16-byte aligned. Input evaluation once in source order
and initialization verification are mandatory. A vector is not a foreign C
ABI type; use an explicit scalar or array bridge.

The native Cranelift backend emits packed 128-bit vector arithmetic on supported x64 hosts, splitting longer vectors into full 128-bit chunks and handling only the actual remaining lanes with scalar instructions, without requiring AVX, and the C backend has a portable aligned struct
fallback with scalar lane semantics. Numeric reductions, masked loads/stores and checked/default-fill alternatives are described below. See [arbitrary lane counts](../examples/portable_simd_counts/main.hue) for odd shapes and exact mask tails. The [integer example](../examples/portable_simd_int/main.hue) exercises wrapping products and sums. See the [native example](../examples/portable_simd/main.hue).

### SIMD comparisons and masks

`Simd::eq`, `ne`, `lt`, `le`, `gt`, and `ge` compare equal-shaped vectors
lane by lane and return a distinct `std::simd::Mask<T; N>`. Masks retain the
operand lane type and width, and cannot be used as a scalar boolean or
interchanged between vector shapes. Each lane is represented by all zero or
all one bits. Signed comparisons follow signed ordering, unsigned comparisons
follow unsigned ordering, and floating-point comparisons preserve IEEE
unordered/NaN behavior. Use `Mask::any` or `Mask::all` to obtain a boolean,
`Mask::bit_and`, `bit_or`, `bit_xor`, and `bit_not` for mask logic, and
`Mask::select(mask, if_true, if_false)` to select one value per lane.
All three select operands are evaluated once, left to right, not lazily.
Masks do not have a C foreign ABI. See the [mask example](../examples/portable_simd_masks/main.hue).


### Proved contiguous memory transfers

`Simd::from_slice(slice)` loads the first N lanes into its expected vector type.
`Simd::copy_to_slice(vector, destination)` writes the N lanes to an ordinary
mutable slice. The verifier must establish that the *whole* range is live,
initialized for reading, and in bounds, and that the destination is writable.
The source vector is evaluated by value before the destination expression; any
later argument mutating a vector cannot change the stored snapshot.

```hue
use std::simd::Simd;

fn four(values: &[f32]) -> Simd<f32; 4>
    req: [values.len() >= 4]
{
    Simd::from_slice(values)
}

fn put_four(destination: &mut [f32], vector: Simd<f32; 4>)
    req: [destination.len() >= 4]
{
    Simd::copy_to_slice(vector, destination);
}
```

The fully proved range emits no runtime bounds guard; failed proofs reject
compilation. A different offset can be selected with an ordinary proved
subslice. The native implementation reads/writes actual lane bytes only,
including scalar tails, never vector storage padding. Both backends accept
slices with ordinary element alignment. Writes are accounted for by the
verifier's existing footprints, not a silent unchecked memory operation.
See [the transfer example](../examples/portable_simd_memory/main.hue).

### Checked and masked contiguous memory

- `Simd::load_or(slice, fallback)` returns the fallback lane wherever the slice
  is too short. `Simd::load_or_default(slice)` uses zero for those lanes.
- `Simd::load_select(slice, mask, fallback)` loads only enabled in-range lanes.
- `Simd::store_select(vector, destination, mask)` writes only enabled in-range
  lanes; all other destination elements remain unchanged at runtime.

The checked variants explicitly evaluate operands once in source order and
guard each actual memory access. Neither backend reads disabled or out-of-range
lanes. The verifier still checks provenance and liveness and conservatively
accounts for every potentially enabled lane. Known integer comparison mask lanes are tracked; unknown mask bits
remain conservative. Later operands that
alter the captured slice backing are rejected; evaluate those expressions
before borrowing the slice instead. For a fully proved range with every lane
enabled, use the unguarded-by-construction transfer API above.
See [the checked memory example](../examples/portable_simd_checked_memory/main.hue).


### Indexed memory

Use a `Simd<usize; N>` index vector with the same number of lanes as the data.
- `Simd::gather_or(slice, indices, fallback)` and `gather_or_default(slice, indices)` load a fallback or zero for out-of-range indices.
- `Simd::gather_select(slice, mask, indices, fallback)` also uses fallback for disabled lanes.
- `Simd::scatter(vector, slice, indices)` and `scatter_select(vector, slice, mask, indices)` skip out-of-range indices, and disabled lanes where relevant. Writes proceed in lane order, so the last enabled duplicate wins.
- `Simd::gather_proven(slice, indices)` and `scatter_proven(vector, slice, indices)` require each index to be independently proven in bounds. These emit no lane bounds guard; they are not unchecked operations.

Explicit vectors built from verified arrays and splats retain lane facts in the verifier.
Unknown index ranges produce conservative projected read/write footprints. Known false
mask lanes do not contribute effects. The checked operations never calculate an
out-of-range access, even for the maximum unsigned index. Both native backends
preserve argument evaluation order and perform exactly the same lane operations.
Mask type follows Hue's data-lane mask convention.
See [the indexed example](../examples/portable_simd_indexed_memory/main.hue).


### Mask construction and bitsets

`Mask::from_array([bool; N])`, `Mask::splat(bool)` and `Mask::from_bitmask(u64)`
construct a mask with an expected `Mask<T; N>` type. `Mask::to_array(mask)`
returns a fixed boolean array; `Mask::to_bitmask(mask)` returns a 64-bit integer
with lane zero in the least significant bit. Bits at positions greater than or
equal to N are ignored on construction and zero on extraction. Canonical
native lanes have either all zero bits or all one bits, for every lane width.
Known boolean and integer-derived masks preserve facts across bitwise logic and
`any`/`all`. See [the mask conversion example](../examples/portable_simd_mask_conversions/main.hue).


### Single-lane operations

`Simd::extract(vector, index)` and `Mask::test(mask, index)` require an independently
proven lane index. `Simd::replace(vector, index, value)` and `Mask::replace(mask, index, bool)`
return updated copies; `Simd::set(&mut vector, index, value)` and
`Mask::set(&mut mask, index, bool)` update the original typed value. Known
unmodified lanes retain their proof facts. These operations accept dynamic indices
when the verifier establishes the bound, and emit no runtime bounds guard.

`extract_or` and `test_or` accept an explicit scalar fallback; `replace_if_in_bounds`
and `set_if_in_bounds` skip modification for an invalid index. Their guard is
evaluated before computing the actual access. Vector and mask operands are
evaluated just once; mutating the captured destination through a later operand
is rejected. Pure lane extraction and testing are also available in proof expressions.
See [the lane-access example](../examples/portable_simd_lane_access/main.hue).
Individual integer lane facts can appear in a requires clause, allowing a caller to prove dynamic index vectors before a guard-free gather. Known mask bits can similarly appear in requires clauses. Register-sized constant lane extraction and replacement lower to native extract/insert lane operations.


### Lane permutations

For vectors or masks, `swizzle(input, indices)` selects lanes from one input and
`shuffle(left, right, indices)` selects from the conceptual concatenation of two
same-shaped inputs. The `Simd<usize; M>` index vector determines the output
count. All indices must be proven in range; `swizzle_or` and `shuffle_or` accept
an explicit fallback vector/mask for out-of-range lanes. A literal register-size
permutation lowers to register extract/insert-lane IR on baseline x64, without
requiring a runtime shuffle helper.

`reverse` reverses all lanes; `resize(input, fill)` truncates or fills to the
expected output shape. `interleave_low` / `interleave_high` return the two halves
of the alternating sequence of two equal-sized vectors. `deinterleave_even`
/ `deinterleave_odd` recover the two original vectors from those halves,
including odd lane counts. The same operations work on canonical masks.
See [the permutation example](../examples/portable_simd_permute/main.hue).


`rotate_lanes_left(input, count)` / `rotate_lanes_right` rotate all lanes by
`count modulo N`. `shift_lanes_left(input, count, fill)` / `shift_lanes_right`
move lanes in the corresponding direction and fill newly uncovered lanes.
A shift by N or more fills the entire result. Counts are unsigned and may
be dynamic or the maximum u64 value; unchecked out-of-bounds loads are never
issued. The `rotate_elements_*` and `shift_elements_*` names are aliases.
Literal counts use the common permutation lowering, including register
operations where possible. See [the rotation example](../examples/portable_simd_rotation/main.hue).


### Integer numeric operations

In addition to wrapping add/subtract/multiply and bitwise AND/OR/XOR:

- `bit_not`, `wrapping_neg` and signed `wrapping_abs` operate modulo lane width.
- `saturating_add`, `saturating_sub` clamp to the lane's numeric range.
  Signed `saturating_neg` and `saturating_abs` map the minimum signed value
  to the maximum rather than overflowing.
- `min` and `max` compare integer lanes according to signedness.
- `wrapping_shl`, `wrapping_shr` and `rotate_bits_left/right` use an integer
  count vector of the same lane type and reduce every count modulo its bit width.
  Signed right shifts sign-extend; unsigned right shifts zero-fill.

All operations are defined for every input bit pattern. Native C uses unsigned
representations and guarded saturation arithmetic, not signed C overflow or
out-of-range shifts. Cranelift emits packed byte/word saturation where supported
and exact scalar fallback for wider saturation and variable lane shifts. The
verifier retains exact known numeric results but does not infer a zero shift
from an unknown count. See [the integer numeric example](../examples/portable_simd_integer_numeric/main.hue).


### Integer bit counts and reductions

`count_ones`, `count_zeros`, `leading_zeros`, `trailing_zeros`, `leading_ones`
and `trailing_ones` return `Simd<u32; N>`. The count is relative to the actual
input lane width, including zero/all-one edges. `reverse_bits` and `swap_bytes`
return the original integer vector type, preserving bit representation.

`reduce_sum` and `reduce_product` (aliases `wrapping_sum/product`) fold all
lanes with lane-width integer wrapping; `reduce_min`, `reduce_max`, `reduce_and`,
`reduce_or` and `reduce_xor` return one scalar of the input lane type. All
reducers exclude storage padding. See [the bit-count and reduction example](../examples/portable_simd_bit_reduce/main.hue).


### Proved and explicit fallback integer arithmetic

`Simd::add/sub/mul/div/rem` (also available with the `_proven` suffix) require
the verifier to establish the ordinary Hue scalar arithmetic requirements
for each lane. Division and remainder require nonzero divisors and exclude
signed MIN/-1. `clamp(vector, lower, upper)` requires ordered bounds for
every lane. No runtime checks are inserted into these proved operations.

`add_or`, `sub_or`, `mul_or`, `div_or`, `rem_or` take a third vector providing
one fallback value per invalid lane. `clamp_or` accepts a fourth fallback vector
for reversed bounds. The generated code explicitly handles overflow, zero or
invalid divisors and reversed limits rather than performing invalid C arithmetic.
Other lanes still produce their normal result; all fallback operands evaluate
once in source order. Lane facts may be proved individually with
`Simd::extract` in a requires clause. See [the arithmetic example](../examples/portable_simd_proven_arithmetic/main.hue).


### Numeric and bit casts

`Simd::cast(input)` uses the expected vector type; lane count is preserved.
Integer-to-integer conversion wraps modulo the destination width, integer-to-float
and float-to-float conversions use native floating-point rounding, and float-to-integer
conversion truncates toward zero with saturation (NaN maps to zero, out-of-range
values clamp to the destination limits). `cast_proven` accepts integer types and
requires every lane to fit exactly without wrapping. `to_bits` / `from_bits`
convert between f32/u32 and f64/u64 vectors bit-for-bit, preserving NaN payloads
and signed zero. `Mask::cast` preserves Boolean lanes and changes canonical
mask width to the expected shape. See [the casts example](../examples/portable_simd_casts/main.hue).


### Endian byte conversions

`Simd::to_le_bytes(v)`, `to_be_bytes` and `to_ne_bytes` flatten each numeric lane to its little-endian, big-endian, or target-native representation. Lane order is unchanged; only the byte order *inside* each lane changes. The returned `Simd<u8; M>` has `M = N × sizeof(T)` and requires `M <= 64`. `from_le_bytes`, `from_be_bytes`, and `from_ne_bytes` use the expected numeric SIMD type and require the same payload width. These are bit conversions, not numeric casts; signed integer bits, NaN payloads, infinity and signed zeros survive round trips. Pointer provenance is not a byte representation and is rejected.

`to_le_byte_array`, `to_be_byte_array`, `to_ne_byte_array` and their inverse `from_*_byte_array` use an inline `[u8; M]` instead of a byte vector. They cover **every** supported 1–64 numeric lane count, including a full 512-byte `Simd<u64; 64>` payload. No allocation is needed. The conversion accesses payload bytes only, not vector alignment padding. The verifier tracks exact known explicit-endian bytes and reconstructed lanes. Native-order facts remain conservative for portable/custom targets, because compile-host endian facts must not be substituted for another target's byte order. X64 Cranelift uses register bitcasts when the exact little-endian payload fits, or exact payload transfers and per-lane byte swaps; C uses native payload copies or explicit portable unsigned bit shifts. See [the byte example](../examples/portable_simd_bytes/main.hue).

### Floating-point vector operations

`abs`, `neg`, `recip` and `copysign` are native floating-point lane operations.
The register path uses packed operations and a bit-select sign mask; wide/tail
vectors preserve exact lane boundaries. `min/max` ignore a single NaN, return
the right NaN when both are NaN, and resolve equal signed zeros deterministically
(minimum chooses negative zero, maximum chooses positive zero).

`is_nan`, `is_finite`, `is_infinite`, `is_sign_positive/negative`,
`is_normal`, `is_subnormal` and `is_zero` return canonical masks.
`reduce_sum` and `reduce_product` fold strictly in ascending lane order;
`reduce_min/max` apply the same NaN and zero rules. No fast-math or reassociation
is implicitly enabled. See [the float example](../examples/portable_simd_float_core/main.hue).

### Floating-point square root and rounding

`sqrt` computes the native IEEE square root, including signed zero and NaN
for negative operands; Cranelift uses packed square root on register chunks.
`trunc`, `floor`, `ceil`, `round` (ties away from zero), and
`round_ties_even` use guarded IEEE bit-field rounding rather than approximate
floating additions. `fract` is the original value minus its truncation.
Signed-zero rounding results, infinities, subnormals and halfway values are
handled explicitly. Hosted native C/Cranelift profiles are covered by independent
Rust scalar-oracle tests. Freestanding C square root has not yet been verified.

### Hosted vector math

`mul_add(a,b,c)` computes fused a*b+c, with one final rounding. On baseline
Cranelift targets without selected FMA hardware, it calls the target's scalar
fused math routine for each lane rather than doing multiply then add.
`sin`, `cos`, `exp`, `exp2`, `ln`, `log2`, `log10` use the platform math
implementation; `log(a,base)` computes ln(a)/ln(base). These are intentionally
hosted-runtime operations, rejected for freestanding and APE targets until
there is a suitable standalone implementation. Native Linux links libm only
when a reachable math operation needs it; custom external targets supply their
own runtime links. Verified Windows C/Cranelift dev and release profiles match
Rust scalar reference, including cancellation that distinguishes fused math
from multiply-plus-add. Transcendentals allow platform rounding differences.

### Float sign, angle, bounds and proof-checked conversion

`signum` yields +1 or -1 according to the sign bit (including signed zero
and infinities); NaN remains NaN. `to_degrees` and `to_radians` multiply by
the correctly rounded conversion constant and lower to packed multiplication.
`clamp(a,lo,hi)` requires ordered, non-NaN bounds proven independently lane by
lane. Currently, the verifier can establish exact floating values from literals,
negation and known bit representations, not arbitrary symbolic float ranges.
`clamp_or(a,lo,hi,fallback)` handles reversed or NaN bounds explicitly, including
when bounds are dynamic. With valid bounds, a NaN input remains NaN.
`to_int_proven` requires each source lane to be finite and its truncation to
fit the expected integer SIMD type. C emits a direct cast; Cranelift emits the
native conversion instruction (the target backend may retain trapping guards;
not yet audited for removal). Regular `cast` remains saturating. Compiler facts
are not carried through unknown foreign arithmetic or mutable-loop induction.

### Additional signed and unsigned numeric operations

`abs_diff(a,b)` returns same-width **unsigned** lanes even when the inputs
are signed; MIN/MAX differences are exact, without overflowing signed arithmetic.
Signed `abs` and `neg` alias wrapping absolute value and wrapping negate;
`signum` returns -1, 0 or +1. `is_positive` and `is_negative` return masks.
All operations preserve arbitrary lane counts and use packed compare/select
and modulo subtraction where the backend supports them.

### Mask searches and canonical representation

`Mask::first_set` and `last_set` return `Option<usize>`, with no result when
all lanes are false. The verifier keeps the result index bounded by the actual
lane count even when the mask is dynamic. Mask summaries (any/all/to_bitmask,
first_set/last_set) may appear in proof expressions. `select_mask` selects
between masks lane-by-lane. `to_simd` returns same-width signed 0/-1 lanes;
`from_simd` requires the verifier to prove those canonical values, and can
round-trip a runtime mask without checks. `from_nonzero` explicitly maps any
nonzero integer to true. Mask width and lane count must match: no implicit
reinterpretation of invalid mask bits. Cranelift lowers full 128-bit chunks
of bitmask/search reductions to register high-bit extraction, with scalar tails.

### Mask ordering and clamping

Masks compare lane-wise with Boolean order false < true, not the signed
order of their canonical integer storage. `Mask::eq/ne/lt/le/gt/ge`
return masks; `min` is Boolean AND and `max` is OR. `simd_eq`,
`simd_ne`, `simd_lt`, `simd_le`, `simd_gt`, `simd_ge`, `simd_min`,
`simd_max` and `simd_clamp` are available both for masks and numeric
vectors as aliases of the corresponding Hue operations.

`Mask::clamp(a, lower, upper)` requires independent proof that no lane
has lower=true and upper=false. A known-false lower or known-true upper
establishes an ordered lane, as does the same direct local for both bounds.
No runtime validity test is needed for proved clamp. `clamp_or(a,lower,
upper,fallback)` selects a fallback mask lane only for reversed bounds.
All operands are evaluated once from left to right. Mask order operations
are also pure proof expressions, with exact Boolean facts when known;
unknown inputs are not assumed to be ordered.

### Proven masked memory and zero fallback

`load_select_or_default(slice,mask)` substitutes zero for disabled or
out-of-range lanes. `load_select_proven`, `store_select_proven`,
`gather_select_proven`, and `scatter_select_proven` mirror their checked
counterparts but require every possibly enabled lane to be proven in range.
A disabled lane can use an out-of-range index (including usize::MAX); it is
never dereferenced. Validation also preserves the captured live backing across
operand evaluation and accounts for every possibly written lane. C and
Cranelift retain the mask condition but omit the per-lane length comparison
for independently proven accesses. Enabled duplicate scatter indices preserve
ascending lane order, so the last enabled lane wins.

### Zero-copy vector borrows

`Simd::as_array(&vector)` returns `&[T; N]`, and `as_mut_array(&mut vector)`
returns a mutable fixed-array reference. `as_slice` / `as_mut_slice` return
slice views with an exactly known length of N. All views address the original
lane payload; no allocation, copying, or exposure of alignment padding takes
place. The verifier keeps the originating storage identity and enforces
read/write permissions and lifetime. The C backend uses a real inline-array
subobject and common-initial-sequence lane view, with static size, alignment,
and offset checks; the native Cranelift pointer remains unchanged. The
reference must originate in a live initialized vector, not a temporary value.

### Lane counts and range extraction

`Simd::len(vector)` and `Mask::len(mask)` return the exact lane count, while
preserving any effects of evaluating their argument once. `extract_range(v,start)`
returns the expected shorter SIMD shape. The verifier requires the start plus
output lane count to fit the original vector; literal starts use register
permutation lowering, dynamic proved starts copy precisely the selected lane
payload. `swizzle_dyn` follows byte-vector semantics: u8 lane indices outside
the source select zero. Bit count operations still infer u32 lanes for existing
code. Give an expected same-width unsigned SIMD type, or use the corresponding
explicit `*_lanes` form, to retain the input width as with Rust portable SIMD.

`Simd::interleave(a,b)` and `deinterleave(a,b)` return two vectors in a fixed
array, indexed by [0] and [1]. The same operations apply to Mask. Each input
is evaluated exactly once in source order; the pair is an invertible
permutation even with odd lane counts. Individual low/high and even/odd
operations remain available when only one result is required.

### Proved scalar-slice vector chunks

`Simd::load_chunk_proven(src, chunk)` and
`Simd::store_chunk_proven(value, dst, chunk)` transfer precisely one complete
vector. Require or guard `chunk < slice.len() / N`. No bounds check or
division is emitted for an independently proven transfer; the native address
is the chunk index times the scalar payload width. Partial trailing chunks
are not touched. The index is evaluated once; a later operand must not
invalidate or replace the captured slice backing. Unlike reinterpreting an
arbitrary scalar slice as a vector reference, this works with unaligned
scalar addresses and padded odd-sized vector types on both C and Cranelift,
without type punning or reading padding.

The checked variants, `Simd::load_chunk_or(src,chunk,fallback)` and
`Simd::store_chunk_if_present(value,dst,chunk)`, require no chunk-bound
contract. A missing or incomplete chunk returns the full fallback or
performs no write. The guard compares the index against `len / N` before
forming any address, even for `usize::MAX` or an empty slice. All arguments
are evaluated exactly once, including fallback on a valid read. A conditional
store does not establish initialization or preserve stale lane facts.

### Pointer and reference gathers/scatters

`Simd::gather_refs([&T; N])` and
`Simd::scatter_refs(value, [&mut T; N])` operate on tracked pointer lanes.
`gather_ptrs_proven([^T; N])` and `scatter_ptrs_proven(value, [^mut T; N])`
accept raw-pointer arrays with individually verified provenance. The selected
forms `gather_refs_select`, `scatter_refs_select`,
`gather_ptrs_select_proven` and `scatter_ptrs_select_proven` take a mask
(and an explicit fallback on gathers). Every potentially enabled lane needs
a live initialized pointee and the required permission, but independently
known false mask lanes may contain unproved raw pointers without dereference.
Operands are captured in source order, each lane is processed in ascending
order, and duplicate destination pointers use the last enabled value.
For contiguous access through a typed raw fixed-array pointer, use
`Simd::load_ptr_proven(^[T; N])` (lane type and length can be inferred) and
`Simd::store_ptr_proven(value, ^mut [T; N])`. The selected forms
`load_select_ptr_proven(pointer, mask, fallback)` and
`store_select_ptr_proven(value, pointer, mask)` access only enabled lanes.
Each potentially enabled lane must independently have live, initialized
storage and the required permission. An all-false mask needs no pointee
proof and does not form any addresses. Operand evaluation remains once,
left to right, even when no lane is selected. The fixed-array pointer
establishes contiguous extent without inferring an allocation from a
single scalar address; it requires only scalar alignment. Unmasked native
transfers copy exactly N scalar lanes, with packed chunks and exact tails,
not the potentially padded vector size. Stores do not initialize previously
uninitialized storage.

Pointer arrays are distinct from numeric vectors: addresses are never treated
as integers to manufacture provenance. The current verifier accepts tracked
local pointer arrays; opaque reference-array parameters require additional
per-lane contracts rather than assuming arbitrary provenance.

### Nominal thin raw-pointer vectors

`Simd<^T; N>` and `Simd<^mut T; N>` are nominal thin-pointer vector types,
with the same 1–64 lane count and payload/padding rules. They support array
conversion, splat, lane and permutation operations. `ptr_eq`, `ptr_ne` and
`ptr_is_null` produce `Mask<i64; N>`; `select_ptrs(mask, a, b)` selects
pointer lanes. The pointer-vector variants of gather and scatter are named
`gather_ptr_vector_proven`, `scatter_ptr_vector_proven` and their respective
`*_select_proven` forms. Independently proven pointer identities survive
known lane selections; unknown address identities remain unproved. Numeric
casts cannot manufacture pointers and ordered raw-pointer comparisons are
not silently given integer semantics. The compiler rejects raw-pointer
vector masks, using the explicit signed address-width mask type instead.

`ptrs_from_slice_proven(src, indices)` and
`ptrs_from_mut_slice_proven(dst, indices)` form raw-pointer SIMD lanes from
a live scalar slice, requiring each index to be independently in bounds.
The `*_select_proven` forms take an address-width signed mask and fallback
pointer vector: disabled lanes never form an out-of-range address. The
verifier records the exact backing identity and coordinates, including
subslice offsets, and subsequent pointer gathers/scatters require that
provenance to remain live. Dynamic indices can be proved with contracts.
`ptr_addr` exposes address bits as `Simd<usize; N>`; explicit
`ptr_from_addr_unproven` reconstructs raw addresses on supported x64 targets
but does not establish dereferenceable provenance, even when runtime bits
match an earlier pointer. Use the verified slice-index route for accesses.

Pointer address arithmetic: `ptr_wrapping_add/sub/offset` apply unsigned
machine-address wrapping with pointee-size scaling; the corresponding
`ptr_wrapping_byte_* ` forms use a one-byte scale. Only independently
known zero lane offsets retain established provenance. Nonzero wrapping
arithmetic produces opaque raw addresses until an independent proof supplies
a live backing (prefer the slice-index construction API).
`ptr_cast` casts raw-pointer lanes to an explicitly expected pointer vector;
`ptr_cast_const` and `ptr_cast_mut` change the pointer type's mutability.
Changing pointee type forgets provenance, and changing const to mut does not
grant write permission. `ptr_with_addr_unproven` replaces address bits but
does not manufacture proof. These are explicit x64 address operations, not a
claim of Rust's strict-provenance model for arbitrary out-of-range pointers.

### CPU target profiles

Hosted x86-64 Windows/Linux builds default to portable baseline instructions.
`hue build --release --target-cpu native` enables the supported features
detected on the build host, including SSSE3/SSE4, AVX/AVX2, FMA, BMI and
POPCNT where available. It is opt-in, because the result may require a newer
CPU than the portable binary. Both C and Cranelift use the selected features;
generated C explicitly disables implicit FMA contraction so separate float
operations retain their semantics. The JSON build report lists target_cpu
and cpu_features. Native object caches include the selected CPU and feature
fingerprint; proof verification is independent of that tuning choice.

## Hosted child processes

`std::process` provides explicit child spawn, poll, wait and close with scoped native handles, plus bounded blocking merged-output capture, NUL-separated arguments, and no implicit shell. Hosted command-line arguments are provided through a demand-selected native entry wrapper. See [process ownership and status rules](PROCESS.md).

### Standalone declaration-list macros

A procedural macro taking and returning DeclListSyntax can be invoked at module scope with a brace group inside brackets. The input must be an ordinary declaration list, not statements or imports. The returned declarations go through normal name resolution, typing and verification.

    use api::*;
    #State[{
        pub struct Counter {
            #[default(5)]
            points: i32,
        }
    }]

The external API in examples/declaration_blocks/bindings/lib.hue implements State using a resolved record attribute, which composes the standard default constructor and scalar C representation generators. Neither the block nor the generated attribute bypasses normal visibility or proof checks. Local declaration macros can splice declaration-list values into quote; cross-package definition-written names are not implicitly resolved at the caller. Current limits: 64 input declarations, 64 KiB input, bounded expansion and evaluation; imports, project directives, foreign declarations and recursive standalone macros are not valid generated output. Lifecycle-specific implementation builders and lexical closures are separate future work.

Run from examples/declaration_blocks:

    hue verify main.hue --extern api=bindings/lib.hue --deny-trust --deny-unchecked
    hue build main.hue --extern api=bindings/lib.hue --backend cranelift

Standalone declaration macros may also shape receiver-free functions into ordinary implementation blocks. In a library macro, use the resolved trait path for trait_methods and a literal local receiver identifier for both builders:

    pub macro fn Lifecycle(block: DeclListSyntax) -> DeclListSyntax {
        std::syntax::trait_methods(block, pkg::lib::LifecycleTrait, "ScriptObject")
    }
    pub macro fn Methods(block: DeclListSyntax) -> DeclListSyntax {
        std::syntax::inherent_methods(block, "ScriptObject")
    }

The builders insert a value receiver (self), preserve function visibility and source origins, and submit the output to ordinary trait coherence, method name resolution, effects and proof checking. They currently accept nongeneric synchronous functions and a concrete local receiver; neither default lifecycle hooks nor receiver generation is implicit. External trait members must have the visibility required by the caller. See examples/declaration_methods for a real external API, lifecycle hook calling self.refresh(ctx), and an inherent scoring method.

### Scoped arrow callbacks

Scope-local callback literals support inferred and explicit parameter types:

    macro apply {
        ($value: expr, $callback: expr) => { ($callback)($value) }
    }
    let mut counter = Counter { hits: 0 };
    #apply[&mut counter, (s: &mut Counter) => { (*s).hits = 42; }];
    let hits = #apply[&counter, (s) => (*s).hits];

Direct invocation is also valid: ((x, y) => x + y)(2, 40). All arguments evaluate before parameter bindings enter scope, once each. Captures use ordinary lexical scopes, and callback bodies go through normal ownership, borrow, initialization, effects and proof verification. A scoped callback is inlined as lexical control flow, not a heap object or an indirect native function. Current version permits immediate invocation or macro expansion to it, not storing, returning or dynamically passing closures. Use a tail expression to yield a result; return and control flow escaping the closure to an enclosing loop are rejected. See examples/scoped_arrow_closures for actual C and Cranelift execution.

The trait_methods builder also accepts concrete resolved trait type arguments after the receiver name. For example, a library can declare a generic LifecycleTrait<API>, define a concrete EngineAPI, and expose:

    pub type ScriptContext = Context<EngineAPI>;
    pub macro fn Lifecycle(block: DeclListSyntax) -> DeclListSyntax {
        std::syntax::trait_methods(block, pkg::lib::LifecycleTrait, "ScriptObject", pkg::lib::EngineAPI)
    }

The generated implementation selects LifecycleTrait<EngineAPI>. The script only writes its ordinary callback signature with ScriptContext. Generic runtime operations retain the concrete static trait dispatch. See examples/static_runtime_context for an external library, both EngineAPI and MockAPI specializations, and a cross-package arrow callback capturing the computed runtime value. The builder requires exact trait arity and visible concrete nominal types or aliases; normal typing detects incorrect implementations.

### Synchronous native lending

A trusted native interface can lend an initialized C-layout object to a separately verified callback while passing a tracked mutable environment from Hue:

    trusted ffi fn lend(cb: fn(&mut State, &mut Environment) -> i32,
                       env: &mut Environment) -> i32
        effects: [Read(env), Write(env), Lend(cb, env)];

    fn update(state: &mut State, env: &mut Environment) -> i32
        req: [Disjoint(state, 1, env, 1)] {
        // Ordinary independently verified callback body.
        (*state).hits
    }

The native contract promises same-thread synchronous invocation, no retention, a valid aligned initialized object disjoint from the exact passed environment, and valid storage for the duration of the invocation. Lend allows only one callback and one tracked mutable environment, with optional scalar inputs; the callback must be known, independently verified, allocation-free and isolated to its two references. It may require precisely the full-object Disjoint contract, not arbitrary extra preconditions. Only closed C-layout scalar objects and scalar/Unit returns are permitted; nested scalar arrays are supported inside records, but pointer fields, invariant-bearing/variant/prefix layouts and top-level array references are rejected. The caller conservatively loses known environment values across the foreign write unless established by an explicit contract. Strict --deny-trust rejects the foreign contract; --deny-unchecked remains usable. See examples/lent_callbacks for actual C/Cranelift runs and a foreign lender with layout assertions. The callback currently has an explicit environment; automatic closure-environment generation is a separate compiler step.

The ordinary verifier also accepts two writable or shared/mutable closed C-layout object references with a caller-proven full-object Disjoint(a, 1, b, 1) requirement. Distinct synthetic entry roots alone never prove disjointness.

A synchronous lender can now receive an inline native arrow instead of a named callback:

    let mut env = Environment { amount: 2, observed: 0 };
    let result = lend((state, env) => {
        if (*state).hits == 40 && (*env).amount == 2 { (*state).hits = 42; };
        (*env).observed = (*state).hits;
        (*state).hits
    }, &mut env);

The compiler lifts the literal into a private, ordinary independently verified Hue function with the full-object Disjoint precondition. Callback parameter types are inferred from a same-module lender; imported lenders currently require explicitly typed parameters and a builtin scalar/Unit result. Source spans remain those of the authored callback. The generated callback cannot capture enclosing locals directly: put captured values in the explicit environment for now. Native generation is confined to concrete enclosing functions.

### Same-module generated-source adapters

A generated Hue module may explicitly include authored declarations:

    #[include_source("../res/counter.hue")]

The compiler reads the relative .hue file as declarations of the current module without concatenating text or manufacturing source locations. This preserves private state access and authored-file diagnostics. Include identity is checked for duplicates/cycles, caches recheck the original file, and ordinary import/type/proof resolution still applies. Relative parent paths are supported; absolute paths, native imports and project configuration in fragments are rejected. Budget: 32 levels, 256 files, 1 MiB per fragment and 8 MiB total. A basename such as counter.gen.hue has the canonical module identifier counter_gen; collisions with real counter_gen.hue are rejected.

A block generator can generate the actual state C layout instead of a separate mirror:

    pub macro fn State(block: DeclListSyntax) -> DeclListSyntax {
        std::syntax::annotate_record(std::syntax::c_layout_record(block.single_struct()), pkg::lib::StateDefaults)
    }

The original state becomes a normally checked C-layout record; no authored ABI annotation is required. The generated record must satisfy the normal ABI field requirements. The symbols JSON distinguishes declared_method_visibility from effective visibility and includes generated_by with canonical macro identity, definition and invocation locations. That lets a script registry discover explicitly public Methods members while private helper access and private receiver restrictions are unchanged.

### CompactString equality

`a.equals(&b)` and `a.equals_text(text)` compare UTF-8 byte content without copying, allocating, or consuming either owner. The existing `as_string()` conversion still checks the private inline representation; heap-backed views expose their already validated bytes. The equality itself does not perform a second UTF-8 validation. Two shared CompactString inputs may be the same object; the verifier deliberately does not infer `Disjoint` from different parameter names. The supported multi-owning-enum shared interface is allocation-free and scalar-returning, not a writable/escaping reference interface.

### Caller-backed ring deque

`std::collections::ring` provides `empty(capacity)`, `try_push_front`, `try_push_back`, `pop_front`, `pop_back`, and `get`. Use an initialized `[Option<T>; N]` or compatible caller-owned slice and keep the returned `RingCursor` with that same buffer. `T: Copy` is statically specialized; no allocation, shifting, division, or modulo. Cursors have private fields and checked length/head bounds. Every operation is O(1); full, empty, capacity mismatch and occupied/vacant target conditions return failure without changing the caller's storage. Zero capacity works. A metadata copy is not a second deque: do not reuse an old cursor after a successful operation, or pair it with unrelated storage. That logical pairing is an explicit caller contract rather than a global ownership relation. See `examples/ring_deque` and `benchmarks/systems/ring_deque_oracle.py`.

### HashSet

`std::collections::HashSet` owns UTF-8 keys and has an allocation-free empty constructor `HashSet::new()`. `try_insert@(text)` returns whether insertion was successful (already-present keys count as success without allocating); `contains(text)`, `remove(text)` and `len()` are nonallocating. Removal returns true when present. Failed insertion preserves existing entries. `#[allocator(Refuse)]` still allows a duplicate, and on the hosted heap table a new empty key can use a spare bucket without allocation. Source typing distinguishes HashSet from `HashMap<bool>` and forbids exposing mapped values; the native implementation reuses the existing verified map storage with a private Boolean payload. Current keys are validated text, not arbitrary generic key types. See `examples/hash_set`.

### Typed time

`std::time` is entirely Hue, without a native clock or allocator dependency.
`Duration` stores u64 nanoseconds; checked constructors accept seconds or
milliseconds and reject overflow. Addition, subtraction and multiplication
return Option; saturating addition explicitly clamps. `Instant` records
monotonic nanosecond ticks (same clock domain only), whereas `UnixTime`
represents nonnegative milliseconds since the Unix epoch. Subtracting a
later instant from an earlier one returns None, as does an unrepresentable
wall-time duration. UnixTime addition refuses fractional milliseconds.
No calendar, timezone, pre-epoch or leap-second mapping is supplied yet.

`std::time::clock` imports the existing hosted OS primitives. `now()`
and `utc_now()` return Option, and `sleep(duration)` rounds fractional
milliseconds upward, rejecting values above 4294967294 milliseconds;
true means the host accepted the sleep, not that it woke at an exact time.
These three operations inherit the native OS contract assumptions only.
Pure duration arithmetic is independently verified and can be used in
freestanding code.

The unsigned checked-product verifier recognizes a guard `x <= L / y`
with a checked nonzero divisor, an exact same-width unsigned constant L
and matching evaluated operand identities. It retains the relation across
the guard branch, not across a reassignment. There is no implicit fallback
runtime overflow check on the proved multiplication.

### Deterministic random streams and wrapping arithmetic

`std::random::splitmix64(seed)` returns an eight-byte state. Every u64
seed is valid. `next_u64()` returns the next SplitMix64 word, and
`next_u32()` takes the high half of a new word. `state()` provides an
explicit replay checkpoint, which can be passed to splitmix64 to resume
the stream. `below(bound)` samples [0,bound) by rejection, avoiding the
bias of applying a remainder to all 2^64 outputs. It returns None for
zero bound without consuming state, or after 128 rejected draws. These
are deterministic noncryptographic utilities, not entropy or secure RNGs.

Unsigned scalar u8/u16/u32/u64 and usize support explicit
`wrapping_add`, `wrapping_sub`, `wrapping_mul`: arithmetic modulo the
type width, including at compile time. Unlike ordinary integer
operators they do not require an overflow premise. C emission performs
the operations at unsigned u64 width before narrowing (no signed
promotion overflow); Cranelift emits native integer-width ALU ops.
Signed scalar wrapping and rotate intrinsics are not provided here.
Unsigned remainder now also proves result < a positive divisor with the
same evaluated identity, supporting range contracts without redundant
runtime checks.

### Process environment and current directory

`std::process::environment::get@(name,&mut bytes)` copies the requested
variable's bytes, and `current_dir@(&mut bytes)` copies a directory
snapshot. No trailing NUL is written. The returned ReadResult contains
the actual byte count and portable status. An empty variable is success
with zero bytes; a missing variable returns not_found. An insufficient
buffer returns capacity_exceeded without changing it; invalid keys
(empty or containing '=') are rejected. Windows reads wide native values
and converts them to UTF-8 before copying; POSIX preserves native bytes.
Concurrent environment mutation through foreign APIs is unsupported.
Temporary host allocations are reflected by the allocating call syntax.
No setters, global directory changes, shell evaluation or environmental
enumeration are introduced. Windows native fixture tests both backends
in debug/release. Native Apple Silicon C development/release tests also run
the environment and Unicode current-directory fixture source-free; Linux
native runtime is not yet claimed. See [PROCESS.md](PROCESS.md).

For testing build examples/process_environment/main.hue then run
`python examples/process_environment/run.py <exe>`; the harness creates
a private child environment and a temporary Unicode directory.

### Geometry

`std::math::geometry` extends the scalar vector/matrix primitives with cross product, scale, squared length, interpolation, identity matrices and a right-handed Hamilton quaternion (xyz vector, w scalar). `Quat::mul` composes rotations right-to-left; `transform` explicitly evaluates q*(v,0)*conjugate(q), including norm-squared scaling for non-unit inputs. `rotate_unit` uses the two-cross-product formula and expects a unit quaternion; it does not normalize or assert floating-point values. `quat_axis_half_angle` accepts the caller's normalized axis and half-angle sine/cosine. These are allocation-free ordinary floating-point functions, no native host dependency, no fast-math request. Full angle/trig remains separate work; normalized vectors and quaternions reject zero and nonfinite inputs and scale by the largest component first. Native [example](../examples/geometry/) and [integer-exact matrix oracle](../examples/geometry_oracle/) cover composition and 48 transforms.

### Scalar floating-point math

f32 and f64 support `x.sqrt()`, `x.abs()`, `x.is_nan()`,
`x.is_finite()`, `x.is_infinite()`, `x.is_sign_positive()` and
`x.is_sign_negative()`. These are scalar compiler primitives, not
one-lane arrays. Classification and absolute value preserve IEEE bit
behavior including signed zero; square root uses native IEEE hardware or
the C compiler builtin, and may yield NaN for negative values.
The verifier retains exact abs/classification facts for known bit values;
square-root results are conservatively unknown. The existing proof
expression whitelist still requires assigning these scalar results to a
local before using them in an assertion. `std::math::scalar` offers
named 32/64-bit wrappers plus portable floor/ceil, the latter still
using the existing singleton-lane rounding implementation.
No new hosted trig support or universal freestanding libm guarantee.

### Inline integer-key hash maps

`std::collections::fixed_u64_map::FixedU64Map<V;N>` provides fixed
capacity, in-place u64-key linear probing with initialized Copy values.
Construct with `empty::<i32;64>(0)`; insert updates an existing key
even when the table is full, otherwise inserts into the first available
slot and returns false with no change if full. The single probe remembers
the first tombstone but keeps searching for an existing key, so removal
never causes duplicate keys or hides a later cluster entry. Get/remove
return Option; contains, len, capacity and clear are included.
There are no allocations or resizing, and no security guarantees for
the fixed hash. Worst-case probe count is N. Tombstones may accumulate
until clear (which is O(N)). The verifier proves memory bounds and length
invariant; dictionary behavior is validated independently by native
oracle tests, not claimed as a full formal map theorem. Native capacities 1, 3, 4, 7, 64, 129 and 4096 pass. Large maps split the
logical probe into verified 32-slot segments, preserving the first
tombstone and exact offset across calls. No restart or second scan.
Small maps use compile-time-selected direct probing (find through 128,
insert through 64) with no segment calls or cursor materialization.

### Path-level file and directory operations

`std::fs::path_metadata@(path,&mut metadata)` queries metadata without
an open handle. It follows host stat semantics and is a snapshot, not
a permission guarantee for a future open. `create_directory@(path)`
creates one directory (parents must already exist). It reports
already_exists (8) rather than replacing a path.
`remove_empty_directory@(path)` removes one explicitly named empty
directory; directory_not_empty (9) refuses removal without traversing
it. `remove_file@(path)` removes one explicitly named file or link,
not a directory tree. The Windows path boundary uses existing UTF-8 to
UTF-16 conversion; POSIX uses native path bytes. The host may differ
on permission, link and directory error details. These are explicit OS
effects with native interface assumptions, not pure operations.
Windows native fixture tests isolated Unicode directory creation,
metadata, wrong-kind/refusal behavior, file and empty directory
removal, and existing read/write regression. Native Apple Silicon C
development/release tests also exercise these operations with isolated
Unicode paths. Linux native runtime is not claimed.

### Exclusive file creation

`File::create_new@(path, buffered(), &mut status)` exclusively creates a
new file and returns the same scoped handle as `File::create@`. Unlike
create, it never truncates an existing path; it reports already_exists
(8) using native CREATE_NEW or O_CREAT | O_EXCL, not an existence check.
The handle requires a nonnull guard and close on all successful paths.
An error setting up the stream after OS creation may leave an empty
new file; the implementation does not subsequently remove the named path.

Native Windows tests exercise UTF-8 names, invalid mode/path, existing
contents, and eight concurrently launched creators: exactly one succeeds
and seven refuse, on both backends and profiles. Native Apple Silicon C
development/release tests also pass this eight-process race and exact existing
file preservation. Linux native runtime is not claimed.

### IPv6 sockets

`Ipv6Endpoint` is 16 network-order address bytes, a host-order u16
port and u32 scope identifier. `loopback_ipv6(port)` and
`any_ipv6(port)` construct numeric endpoints. The tcp6_* and udp6_*
families provide real IPv6-only sockets (explicit IPV6_V6ONLY);
listener/stream/datagram release identities are distinct from IPv4
and from each other, so handles cannot accidentally cross protocols.
Read/write use caller buffers and return the actual bounded byte
count; TCP supports nonblocking, EOF and write-half shutdown; UDP
supports truncation reporting and zero-length datagrams. No implicit
dual-stack, DNS resolution or jumbograms. UDP6 payloads above 65,527
bytes are refused. Windows native loopback and IPv4 regression pass
all four backend/profile configurations; Linux provider source shares
the same contract but is not runtime tested on this machine.

### Numeric IP address conversion

`std::net::address` is source Hue and independent of socket creation.
`parse_ipv4(&bytes)` returns the host-order u32 or None and accepts
only four strict decimal octets, no leading zeros (apart from "0").
`parse_ipv6(&bytes)` returns 16 network-order bytes, with upper/lower
hex, one optional "::" compressed run, and optional final dotted IPv4.
Ports, bracket syntax, whitespace and zone text are intentionally
excluded; `ipv4_endpoint(bytes,port)` and
`ipv6_endpoint(bytes,port,scope)` add these as typed fields without
DNS or OS calls. `format_ipv4(address)` returns a 15-byte inline
buffer with actual len, and `format_ipv6_expanded(address)` returns
exactly 39 lowercase bytes (not shortened canonical form).
`format_ipv6(address)` returns `Ipv6Text` with a 39-byte inline buffer
and actual `len`. It removes leading zero digits in words and compresses
only the longest zero run of at least two words (leftmost on ties).
IPv4-mapped addresses remain hexadecimal, and no zone, port or NUL
terminator is emitted. 257 formatting and round-trip cases cover every
zero-word mask against the Rust reference (the mapped case explicitly
uses the documented hexadecimal representation).
All bounds and storage operations verify without trust/unchecked,
including invalid input. 128 independently generated valid/invalid
IPv6 cases, strict IPv4 edge cases, and formatting/endpoint round
trips pass native C/Cranelift debug/release. The parser's grammar
behavior is tested against an independent reference, not a complete
formal grammar theorem.

### Host resolution

`std::net::resolve_host@(name,port,family,&mut entries,&mut status)`
uses the blocking host resolver; name is an ASCII/Punycode hostname
or numeric address and family is 0, 4 or 6. No connection, service
lookup, reverse lookup or implicit IDN conversion. The supplied port
is copied into each endpoint. The 28-byte ResolvedEndpoint contains
family, network-order address bytes, port and scope; as_ipv4/as_ipv6
return typed endpoint options. Results are in host order and duplicates
are possible. The return count is bounded by caller capacity; status
resolve_capacity_exceeded (11) means the returned prefix filled the
buffer while more records existed. Name-not-found (12) and temporary
resolution failure (13) are distinct. OS resolution is conditional on
the native contract and may consult DNS according to host policy.
Only numeric addresses and localhost are used in native tests.

### Socket readiness waits

TCP listener, streams and UDP sockets, IPv4 and IPv6, expose separate
readable/writable readiness operations (listener wait is readable only).
Timeout milliseconds from 0 through i32::MAX are supported; zero is an
immediate poll. A timeout returns timed_out; host interruption returns
interrupted. ok means the operation may now be attempted, not that the
operation will succeed: EOF and terminal socket errors also wake
waits. Another thread can consume readiness before the next operation.
Socket blocking mode is unchanged. Windows uses select on one socket,
Linux poll (no fixed FD_SETSIZE dependency). Native Windows fixtures
cover timeout, readiness, invalid duration, TCP accept/read/EOF and
UDP readiness with actual loopback packets, plus existing resolver and
IPv4/IPv6 regressions. These are conditional native OS contracts;
Linux provider source is present but not runtime tested here.

IPv4/IPv6 TCP streams and UDP sockets expose independent native blocking read/write timeout setters and getters. Zero restores the unbounded default; invalid durations are rejected without modifying settings. The host may round the timeout. Windows may report timed_out and Linux may report would_block; no connect/accept or transaction deadline is implied. See [networking](NETWORKING.md#per-socket-blocking-io-limits) and the real loopback timeout example.

Both `FixedVec<T; N>` and initialized-prefix `InlineVec<T; N>` support `try_insert(index, value)` and `remove(index)`. Insertion permits `index == len` to append, refuses an out-of-range/full vector without altering its live contents, and shifts the existing suffix in order. Removal returns `Option<T>`, preserving the order of the remaining values; `swap_remove` remains the constant-time unordered alternative. The ordered operations reuse the overlap-safe `std::clone::copy_within` implementation, which can use the optimized native scalar move. They allocate no heap, are O(number of shifted elements), and `InlineVec` does not access an uninitialized tail: it creates the needed final slot through its verified `push` contract first and shifts only the earlier initialized elements.

Generic inline constructors can also be called directly: `FixedVec::<i32; 8>::new(0)` and `FixedU64Map::<i32; 64>::new(0)`. The existing free `empty::<T; N>(fill)` functions remain supported. Both forms preserve the same explicit initialization and capacity semantics.

### Direct scalar rounding

Ordinary `f32` and `f64` receivers now support `trunc()`, `floor()`,
`ceil()`, `round()` (half away from zero), `round_ties_even()` and
`fract()` (source minus truncation). The equivalent width-specific
functions in `std::math::scalar` no longer construct singleton SIMD vectors.
Both native backends reuse the existing exact bit-level lane algorithm,
without heap allocation, calls to libm or SSE4.1-only instructions.
The CLIF regression requires no vector stack storage. Native tests compare
finite values, signed zero, subnormals, half ties and mantissa boundaries
against Rust's scalar results in both backends and profiles; the existing
SIMD rounding oracle exercises NaN and infinity classification as well.
This does not add a general floating-point theorem prover.

### JSON string encoding

`std::json::strings::encode(bytes, &mut output)` emits one quoted JSON
string in disjoint caller buffers. UTF-8 is validated; quotes, backslashes
and control bytes are escaped (short conventional escapes, otherwise
lowercase u00xx); non-ASCII bytes are preserved. No NUL terminator or
heap allocation. Measure and validate before writing, so invalid input
or insufficient capacity leave output untouched and short capacity
reports the exact required size. Input limit is 4096 bytes; worst-case
output is 24578 bytes. The 4096-element inline-array limit is separate
from the slice interface's output size.

The 148-case fixture uses independent Python JSON serialization for
valid strings and explicit rejection cases. It verifies with deny-trust
and deny-unchecked; native Windows C/Cranelift development/release
pass, including a 4096-byte input reporting the full 24578-byte required
capacity and a 4094-byte successful output.

### Dynamic filesystem paths

`fs::read_into@(file, out)` and `fs::write_from@(file, data)` operate on an already-open file and return `Transfer { bytes, status }`. Their checked `BorrowHandle` contract requires the exact live file handle; they preserve the caller's close responsibility, and their result byte count is proved bounded by the caller buffer. They never allocate an additional Hue buffer or insert a runtime ownership token.

`File::open_path@`, `create_path@`, `create_new_path@`, `read_all_path@`
and `write_all_path@` accept byte slices rather than literal C strings.
The native adapter validates 1..4096 input bytes, refuses any embedded NUL
(including a supplied terminator), and copies into a bounded call-local
stack buffer with a terminator before using the existing host provider.
The host file/Unicode conversion may allocate; path staging does not.
Windows interprets strict UTF-8 and POSIX preserves native path bytes.
Creation and ownership policies are the same as the CStr APIs.
`read_all_path@` requires disjoint path and output ranges.
The same bounded path convention applies to `Directory::open_path@`,
`path_metadata_bytes@`, `create_directory_path@`,
`remove_empty_directory_path@`, `remove_file_path@`,
`rename_no_replace_path@`, and `rename_replace_path@`. The rename variants
validate both byte paths before invoking the existing host rename policy;
invalid metadata paths return a zeroed metadata result. These are trusted
native adapters, not pure verified Hue implementations. Directory handles
retain the original checked acquire/release protocol. Native Windows tests
exercise Unicode paths, invalid/empty paths, nonempty-directory refusal,
rename collision/replacement and exact file contents. Native Apple Silicon C
development/release tests also pass these cases, including scoped stream
reads and writes and directory lifetime. See [ASSET_IO.md](ASSET_IO.md);
Apple ARM Cranelift and Linux native runtime are not claimed.

The included `examples/json_validate_cli` uses the argument provider,
dynamic path and complete-file reader, UTF-8 conversion and verified
structural JSON parser as a real executable with documented exit codes.

### Caller-backed streaming window

`std::io::buffer` is available even on freestanding targets. Keep one
`StreamBuffer` cursor paired with its original initialized byte slice;
the cursor stores no pointer, does not allocate and never performs host I/O.
The private invariant is `head <= tail <= capacity`.

```hue
use std::io::buffer::empty;
fn example()->bool{
    let mut bytes:[u8;8]=[1,2,10,4,5,0,0,0];
    let mut stream=empty(bytes.len());
    if !stream.commit(5){return false;}
    let line=stream.through(&bytes,10);
    if !line.ok{return false;}
    if !stream.consume(line.end-line.start){return false;}
    stream.compact(&mut bytes)
}
```

Call `writable(bytes.len())` to obtain a proved half-open range for
direct input into the uncommitted tail. Commit exactly the count actually
written; too-large commits and consumes leave the cursor unchanged.
`readable` returns the live half-open range without copying; consuming
a prefix is O(1), and consuming all unread bytes resets both cursors.
`compact` is an explicit overlap-safe move of only the live suffix,
and fails without mutation when capacity mismatches. `through` searches
at most the first 4096 unread bytes, returns a delimiter-inclusive
range, and does not inspect unpublished bytes. Longer streams can be
processed in bounded chunks. The capacity check does not imply identity:
callers must continue to pair the cursor with the same backing storage.

See [the complete example](../examples/stream_buffer/main.hue) for
view slicing, partial input, refusal, draining and boundary search.
The buffer owns no I/O provider and can be layered over files, sockets
or a custom transport; errors and EOF remain explicit provider statuses.

### Buffered files

Use the same caller-backed cursor with a live scoped file handle. The
`std::io::buffered_file` source macros expand in the caller's acquiring
function so the native handle's lifetime remains visible to the verifier:

```hue
use std::io::buffer::empty;
use std::io::buffered_file::{refill, flush};
// In an allocating function with a live, null-checked file handle:
let mut data:[u8;6]=[0,0,0,0,0,0];
let mut cursor=empty(data.len());
let moved=#refill[file,cursor,data];
```

`refill` reads directly into the unpublished contiguous suffix and commits
the native byte count even on partial EOF/error. `flush` writes only the
readable range and consumes only the number successfully written. The
returned `FileTransfer` reports `bytes`, the native file `status`, and
`buffer_ok`. A capacity mismatch makes no native call. Compaction is
explicit. The macros take named locals, never acquire or release the file,
and do not copy the caller buffer. Host file providers may allocate and
perform buffered host I/O as indicated by their existing `@fn` contracts;
the cursor itself allocates nothing. The caller still owns close/flush
responsibility. See [the native example](../examples/buffered_file/main.hue).

### Buffered TCP streams

The same pointer-free windows work with IPv4 and IPv6 TCP through
`std::net::buffered::{refill, send, refill6, send6}`. Like the file
macros, these expand where the native handle was acquired. A refill
publishes only the received count; a send consumes only the sent prefix.
The returned `TcpTransfer` retains the native status, including would-block,
EOF and interruption. No hidden retry, compaction, allocation or second
socket operation is introduced. Use independent cursors and backing slices
for reads and writes. A zero-length range preserves the provider's
zero-byte semantics. UDP deliberately does not use this stream abstraction,
since datagram boundaries must remain visible.

See [IPv4 loopback](../examples/net_buffered/main.hue) and
[IPv6 loopback](../examples/net_buffered_ipv6/main.hue).

### Hosted standard streams

`std::io::stdio::read(&mut bytes)` reads up to caller capacity from
standard input (one host read, at most 1 MiB). `write_all(&bytes)`
and `write_error_all(&bytes)` write to stdout and stderr respectively,
looping over partial writes and returning the stored byte count and
portable status. `write_text(text)` and `write_error_text(text)`
accept validated UTF-8 text views without adding a newline. On an attached Windows console they transcode complete scalars in a bounded 256-unit stack buffer and call WriteConsoleW; redirected text still emits exact UTF-8, without a BOM. The transfer count is in original UTF-8 bytes, including only complete scalars on a partial console failure.

Zero-length operations succeed without touching host streams; EOF is
distinct from an empty request. The native code does not allocate heap
storage, buffer with C stdio, retune console modes, change signal handlers
or close standard handles. Windows raw byte streams use ReadFile/WriteFile; text uses the native wide console API only when GetConsoleMode identifies a console. POSIX uses read/write and retries EINTR. Nonblocking descriptors can report would_block
with partial progress. POSIX retains the host program's SIGPIPE disposition.
Redirected input/output preserves raw bytes (including NUL, CR, LF and
0xff); interactive raw byte terminal encoding and line mode remain platform-specific. Windows Unicode text printing does not change the console output code page.
The compiler gates reachable native operations on hosted targets;
ordinary byte utilities in std::io remain independent of OS providers.

The hosted `std::io::buffered_stdio` adapter composes the caller-backed
window with the existing raw stream provider. `refill(&mut stream,
&mut backing)` reads directly into the unpublished tail, then commits
the returned count. `flush(&mut stream, &backing, stderr)` outputs the
readable prefix and consumes only the provider's reported transfer count.
Both return the native status, number transferred and `buffer_ok`
(resolved cursor/backing capacity). A capacity mismatch does no I/O;
full refill and empty flush are successful zero-length requests.
Compaction is never implicit. Existing native provider contracts are
the only trust boundaries; no new C code or unchecked operations.
See [buffered standard streams](../examples/buffered_stdio/main.hue)
for a bounded raw-byte copy program.

The JSON validator now emits valid JSON on stdout or a diagnostic on
stderr. Native Windows fixtures check byte-for-byte distinct stdout/stderr
and stdin EOF across both backends and profiles. POSIX runtime untested.

### Compile-time formatted stdout

Import `std::io::printing::{print, println}` and invoke the macros with Hue's
existing staging brackets:

```hue
use std::io::printing::{print, println};
fn example()->i32{
    let name:string="Hue";
    let score:i32=690;
    let status=#print["Game: {}",name];
    if status!=0{return status;}
    #println["; score={}",score]
}
```

The source-authored macros invoke the bounded `std::syntax::format_output`
syntax builder. It accepts literal strings, automatic `{}` and explicit
numeric `{0}` placeholders, named local captures such as `{score}`,
`{{` and `}}` escapes, trailing commas, and
the empty `#println[]`. Invalid braces, nonliteral format strings, missing
or unused arguments, and unsupported format specifiers fail during expansion.

Integer radices have a checked subset of Rust-style format specifications: `x`, `X`, `o`, `b`, optional alternate `#` prefix, optional zero padding, and a literal minimum width from 0 through 128. The default is right-aligned space padding; `0` pads after any prefix. Signed values use the two's complement representation at their original integer width, like Rust's integer radix formatters.

```hue
let n:u32=42;
#println["hex: {n:#08x}; binary: {n:08b}; octal: {n:o}"];
// hex: 0x00002a; binary: 00101010; octal: 52
```

Each explicit radix placeholder selects the ordinary `RadixDisplay` trait with a typed `RadixSpec`, so invalid argument types refuse at compilation. The source-native formatter performs mask/right-shift digit extraction into one bounded 128-byte inline buffer, including prefix and padding, with no runtime format-string parser or C printf. General fill/alignment, decimal width, precision, and Debug formatting are separate extensions.

The builder binds arguments exactly once in source order, including repeated
positional references. It emits ordinary calls with qualified module names
and collision-free local identifiers. Named captures bind each visible local
once after explicit arguments, in first-occurrence order. `hue expand` shows
the generated code.

The output status is the first failure from the native provider; subsequent
pieces are not written, and success is zero. Unlike a panicking printing API,
the caller can handle the error explicitly. The standard-library `Display`
trait statically selects integer, Boolean, Unicode char, validated text or
floating-point formatting; users
can implement it for their own records. Integer conversion uses the existing
21-byte inline decimal buffer. ASCII numeric representations use raw byte output; validated text uses `stdio::write_text`.
Characters convert to their Unicode scalar value with the ordinary verified
integer cast and the source-native UTF-8 encoder, followed by the same console-aware text adapter. Floating output uses
`std::fmt::float`'s bounded native IEEE binary-rational conversion: up to 90
base-10^9 limbs with batched binary exponents, correctly rounded to 9 significant digits for f32
or 17 for f64, trailing-zero removal, scientific notation when appropriate,
and signed zero/NaN/infinity handling. This is round-trip precision, not
Rust-style shortest decimal. It requires IEEE binary32/binary64 and does
not invoke libc formatting, locale state, or heap allocation. A short
caller buffer refuses without writes. The native formatter's capacity
contract is explicitly trusted and independently tested.
There is no runtime format-string parse, formatting heap allocation, implicit
global buffer, or C varargs. The native stdout contract is the same one used
by raw standard streams. Advanced width/alignment/precision/debug specifiers
remain unsupported.

### Decimal integer formatting

`std::fmt::u64_decimal(value)` and `i64_decimal(value)` produce an inline
21-byte Decimal with the digits in `bytes[start..21]`. The extra byte
allows a possible sign without moving existing digits. There is no
heap allocation, C formatter, rounding, locale or NUL terminator. The
signed minimum is handled with checked magnitude arithmetic; the
unsigned loop proves that no unformatted quotient can remain after
20 digits. The returned start has a verified in-bounds invariant.

For existing storage, `write_u64(value, out)` and `write_i64(value, out)`
copy the exact prefix; insufficient capacity returns CapacityExceeded and
the required byte count without writing. `write_decimal` reuses an inline
result. The core formatting and bounds verify with deny-trust and
deny-unchecked. The 429 integer inputs in the native differential fixture
cover signed and unsigned extremes, decimal power boundaries and seeded
random values, with byte strings from an independent Python integer oracle.
The JSON CLI uses the formatter for byte-offset diagnostics.

### Exact JSON floating-point conversion

`std::json::float::parse_f32(text)` and `parse_f64(text)` convert one
complete strict JSON number lexeme (no whitespace, sign-plus prefix,
leading zeroes, hex, NaN or infinity). The result distinguishes invalid
grammar, overflow, and input-length refusal. Underflow rounds to signed
zero; representable subnormals are preserved. A 4096-byte input limit
bounds work. Conversion does not allocate, use locale-dependent parsing,
intermediate floating arithmetic or the host rounding mode.

The explicitly trusted native integer adapter uses fixed 544-limb
unsigned big integers to form an exact rational, extract the target
precision's quotient and round ties to even using the exact remainder.
Binary32 is independently rounded directly, not via binary64 (which
would permit double-rounding bugs). Only live limbs are initialized and
read; the capacity check reports a separate internal limit if exceeded.
No OS service is required by the C adapter. Its arithmetic is covered
by differential tests, not a formal proof of the native C implementation.

The Windows native gates compare both precisions with Rust parsing on
random inputs, exact halfway values, double-rounding traps, signed
zeros, finite extremes, malformed grammar, and near-4096-byte lexemes.
The standalone `scripts/test_json_float_native.py` additionally checks
7006 decimal values against Python binary64 conversion and exact
Fraction distances to neighboring binary32 values.

### Compile-time array, SIMD and scalar shape queries

Concrete type properties can now distinguish fixed inline arrays from
SIMD vectors, comparison masks, slices and references without constructing
a value:

- `is_array::<T>()`, `array_len::<T>()`, `array_element_is::<T,U>()`.
- `is_simd::<T>()`, `is_simd_mask::<T>()`, `simd_lanes::<T>()`,
  `simd_lane_is::<T,U>()`. Lane queries work on vectors and masks.
- `is_integer::<T>()`, `is_signed_integer::<T>()`, `is_float::<T>()`.

Equality predicates compare exact resolved types; changing a type alias
or an array extent changes the compile-time result. Size-like queries
reject an inappropriate representation rather than returning a misleading
zero. All predicates return ordinary compile-time Boolean constants.
Use staged #if for otherwise ill-typed branches:

    fn extent<T: Copy>(value:T)->usize {
        #if is_array::<T>() { array_len::<T>() }
        #else { 0 }
    }

The plain Copy generic specialization domain now includes numeric SIMD
vectors and masks as value types; pointer-lane SIMD is deliberately
excluded from that domain to preserve provenance restrictions. Generic
identity functions can return the same numeric vector without converting
it to an array. No runtime type dispatch or reflection is introduced.

## Noncryptographic hashing

`std::hash` reexports the existing generic `MapKey`, `hash` and
`combine_hash` key policy; it does not change map hashing. Explicit
byte algorithms are FNV-1a-64 and MurmurHash3 x86_32 (little-endian,
seed zero by default). Both expose allocation-free, caller-owned value
states: `Fnv1a64::new()` or `Murmur3_32::new(seed)`, followed by
`state.update(bytes).finish()`. Updates return the new state.
One-shot functions are `fnv1a64(bytes)`, `murmur3_32(bytes)`
and `murmur3_32_seeded(bytes,seed)`.

Arbitrary-length byte updates and `murmur3_32_words(input,output)`
use a portable, allocation-free native C provider. The latter hashes
each input u32 as four little-endian bytes, requires disjoint slices,
and returns false without writes if their lengths differ. Targets
without that C linkage can use pure verified Hue `update_byte`,
FNV's bounded `update_chunk` (at most 32 bytes), and
`murmur3_32_word`. These pure operations work without an allocator.

Neither algorithm is a cryptographic digest or provides keyed collision
resistance. Use `std::crypto` for cryptographic purposes.

## Cryptography (hosted)

The provider-backed [cryptography module](CRYPTOGRAPHY.md) exposes system
secure randomness, SHA-256, HMAC-SHA-256 and full-tag verification. All
operations are explicit @fn calls and report provider failure. Windows
native validation and trust audit are documented; Linux/macOS provider
execution is pending. No deterministic fallback, implicit key generation
or unauthenticated encryption.

### Compact and wide numeric interoperability

The fixed-storage numeric types in std::num use explicit C-compatible records.
The 8/16-bit formats carry their raw integer bits; U128, I128 and F128 carry
the low/high 64-bit words (I128 wraps U128). The generated bridge header includes
static size, alignment, and offset assertions. These records are not an ABI
promise for native C compiler extensions such as __int128, __float128 or _Float16.
See examples/numeric_c_abi for exhaustive compact-format and wide-pattern C
roundtrips through Hue exports and C imports.

### Controller input

`std::input::gamepad` separates controller snapshots from per-window keyboard/mouse events. Portable typed buttons, raw/normalized inputs and edge comparisons; explicit Windows XInput provider. See [Controller input](GAMEPAD.md).




