# Data-stack arrays

Use `[T]` for growable, scope-local scratch with finite capacity and stable addresses across append. `[T; N]` is fixed inline storage. `@[T]` owns growable provider-backed storage. `&[T]` and `&mut [T]` borrow an initialized range.

```hue
fn scratch() -> i32 {
    let mut vertices: [i32] = data_stack(3);
    let mut indices: [usize] = [];
    vertices.push(10);
    let first = vertices[0..1];
    indices.push(0);
    vertices.push(20);
    first[0] = 42;
    return vertices[indices[0]];
}
```

A typed local declaration with an array literal initializes its literal prefix and can infer its backing reservation from bounded direct appends, branch maximums, and literal range loops. The source analysis tracks the upper bound on peak live elements. Straight-line push/pop sequences and simple range-loop bodies reuse slots; branches and control flow that can skip a pop use conservative append counts. Simple immutable parameter bounds from preconditions or an earlier terminating return guard also size runtime-counted loops. The ordinary Memory Checker still verifies the resulting capacity. For example, a proven loop of 65 pushes on an empty `[u8]` reserves 65 bytes, not 64. Unbounded iterations, capacity observations, recoverable try_push, and incomplete source evidence select the full 2 GiB virtual extent on native hosted Windows x86_64 and Apple Silicon C builds for supported element layouts; fixed targets retain the 64-element fallback. The Memory Checker still requires bounded, initialized access. No heap fallback occurs. The contextual constructor data_stack(N) starts empty with a literal logical capacity: native hosted Windows and Apple Silicon C support up to 2 GiB per region, fixed targets at most 4096 elements and 1 MiB. Elements require a pointer-free fixed Copy layout. Supported scalars, records and fixed arrays qualify. An unresolved generic element layout does not qualify, though generic slice APIs can consume the initialized prefix.

- `len()` reads the initialized prefix length. `capacity()` gives the fixed reservation.
- `push(item)` requires spare capacity after evaluating `item`. Verified push emits a direct append without a capacity guard.
- `try_push(item)` evaluates `item` once and returns false when full. Failure preserves the array state after argument evaluation. Append preserves existing views and their extents.
- `pop()` returns `Option<T>`. Successful pop reads and removes the last initialized element and ends all existing view and address lifetimes for that backing. Empty pop returns `None`.
- Indexing, iteration and slicing use the initialized prefix. Writable slices from a mutable local can overlap. Writes through either alias update the common backing.

The Memory Checker models each activation as fresh logical storage. Fixed targets reserve one aligned zero-filled backing symbol per local per emitted function instance; supported native hosts use private call-frame or virtual activation storage as described below. Physical zero-fill gives no Hue initialization evidence. Scope exit ends the lifetime and makes the reservation available to later visits to the same binding. Native code needs no heap provider or runtime provenance counters.

A fixed/static region may not belong to a recursive call component. Taking a function value or packaging a dynamic trait implementation that can reach such a region is rejected because an indirect call or worker could reenter it. Supported private activation layouts avoid that restriction; ordinary memory and lifetime checks still apply. Direct calls may borrow ordinary slices under the usual lifetime and effect rules. Native callbacks and exports are checked for reentry. Foreign code enters through those interfaces and must release shared borrows by return. The executable entry point and compiler-private symbols are outside the foreign calling interface. [Foreign trust](FFI.md)

`HUE-T048` diagnoses invalid storage positions and capacities. `HUE-M040` reports failed push capacity with length, capacity and the reservation site. `HUE-M041` reports unsupported reentry.

```text
hue check examples/data_stacks --memory --json
hue build examples/data_stacks --backend cranelift --deny-trusted-c --out mesh.exe
```

The report counts capacities, alignments, backing bytes and scalar static payload bytes in typed source. Link-time reachability and native specialization can change actual symbols. Heap use and foreign assumptions describe the verified entry's transitive summary when a program entry exists. Native frame size and peak live bytes remain unknown. Freestanding checking can prove this subset needs no allocator. The C-backed [`x86_64-qemu` target](NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu) links data-stack reservations into static RAM and reports the linked footprint and reserved stack. Peak stack usage and general board RAM budgets remain unproved.

Current reuse covers repeated execution of the same binding and equal-typed fixed scratch regions in native hosted Windows call frames when a conservative CFG may-live analysis proves noninterference. Both native C and release Cranelift generators reuse a single region for eligible sequential/exclusive locals. Simultaneously live regions, exposed addresses, distinct element types, and uncertain lifetimes stay separate; trusted or unchecked bodies retain the ordinary placement. The 4 KiB per-region and 16 KiB aggregate pre-coloring budgets remain conservative, and the optimization does not change virtual/freestanding backing. Destination-passing returns and variable-size fields still need layout and lifetime rules. Heap-to-inline lint and optimization require preservation of allocator effects and allocation failure.

Hue adopts stable backing across growth from Goose. Its bounded layout follows the fixed-region direction in Goose's WebAssembly proposal while Hue keeps explicit heap owners for independently managed objects. [Goose overview](https://aardappel.github.io/goose/) [Implementation notes](https://aardappel.github.io/goose/docs/implementation.html) [Independent dynamic data](https://aardappel.github.io/goose/docs/design/owning_dynamic_data.html) [WebAssembly proposal](https://aardappel.github.io/goose/docs/design/wasm.html)

See the [mesh example](../examples/data_stacks/) and [measurements](../benchmarks/DATA_STACKS.md).

### Follow-on representation work

A caller-owned construction region would need an initialized-prefix and capacity contract. A failed construction must specify whether it restores the incoming prefix. Variable-size records need checked field alignment and offsets. A sequential layout can walk record sizes, while random access needs a separately accounted offset index. Growth of an earlier field must preserve the later records or use a verified relocation that invalidates affected views.

Virtual-address reservation alone cannot prove that physical memory is available. A hosted region that commits pages on demand needs an explicit failure model. A bounded target needs a RAM reservation and checked or proven capacity before growth. [Goose stack assignment and destinations](https://aardappel.github.io/goose/docs/implementation.html#62-stack-assignment)

## Native virtual-stack provider

The hosted provider in `crates/huec/src/native/data_stack_region.c` reserves
a stable virtual address region with an inaccessible trailing guard page.
Windows commits page ranges only as needed; POSIX source uses a protected
anonymous mapping and grants access to pages as needed. The default target
reservation is 2 GiB, not physical memory. Append validates the remaining
space and alignment before committing pages, and returns raw storage to
initialize. Rewind preserves addresses and committed high-water space for
reuse, while the compiler must end the old logical lifetime. Region release
is explicit and the descriptor is compiler-private.

Freestanding uses a caller/linker-provided fixed region instead. No OS
functions or libc allocator are called by the provider, even in debug. A
hosted reservation refusal must be reported or trap according to language
semantics; no silent fallback to heap. Both Windows debug and optimized
provider fixtures verify stable pointers across 100,000 appends, independent
regions, page commitment, guard, capacity refusal and rewind; the matching
freestanding object has zero unresolved symbols. Run
`python scripts/test_data_stack_region.py --cc <native clang>`.

The provider is also independently verified on actual Apple Silicon with
strict native C development/optimized and freestanding builds. The 16 KiB
page size is discovered from the OS, not assumed to match Windows. Actual
inaccessible uncommitted pages and trailing guard are tested in isolated
faulting child processes without core dumps; the Mach VM map confirms unmap
after close. Eight concurrent workers establish nonoverlapping live regions
and exercise 400 mappings per profile. Both freestanding objects have no
undefined symbols. The following language lowering uses this provider only
on the explicitly selected native hosted platforms.

## Hosted lowering (Windows and Apple Silicon C)

On native hosted Windows x86_64 and Apple Silicon C builds, compatible
verified data-stack locals reserve a 2 GiB virtual region when they do not
fit the private call-frame budget. Each local has its own descriptor on the
native call frame. The
compiler initializes it before use, commits the initialized prefix before
writes, and releases at the IR lexical End instruction. OS resource exhaustion traps before either push or try_push writes.
try_push returns false only for logical capacity exhaustion; this preserves the
verifier's exact initialized-prefix facts. A pop changes the logical length, retaining committed pages until
scope end. Smaller locals use private call-frame storage on these native hosts;
firmware, freestanding, unsupported targets and custom SDK targets retain
fixed regions (except the existing explicit Windows virtual-stack profile). The logical capacity and all proof rules
are unchanged. This is the first hosted storage lowering, not yet unrestricted
dynamic growth or multi-local placement in shared virtual stacks. The Windows C and Cranelift dev/release builds and Apple Silicon C
dev/release builds of examples/virtual_data_stack passed.

The optimized page-commit fast path checks the descriptor's committed-byte
count inline; only crossing a page boundary invokes the provider. Lexical
End instructions survive native optimizer compaction for data arrays,
including continue, break, and return. The native provider harness queries
Windows memory after close to verify MEM_FREE. Firmware C emission was tested
on the same large-array source: it emits fixed backing, no provider unit and
no hosted links. Run scripts/test_data_stack_region.py --cc CC --hue HUE to
reproduce the provider and native Hue executions (four on Windows, two
C-only on Apple Silicon).

Hosted Windows now also reuses up to four idle virtual mappings, preferring
a thread-affine cache slot and transferring ownership under a slot-specific
atomic lock. Each live local still has independent storage. At lexical end
the mapping returns to the cache unless its committed prefix exceeds 8 MiB or
no slot is available, in which case the OS releases it. Thus idle cache
retention is capped at 32 MiB committed, 8 GiB virtual; cached pages are not
an initialized logical prefix on reuse. The provider test exercises eight
concurrent native workers, simultaneous regions, and explicit test-only cache
trim; freestanding provider output still has no external symbols. Apple
Silicon currently maps and unmaps every virtual activation directly; it does
not inherit the Windows cache or its performance claims.

A straight-line counted literal-integer append loop can now be verified via an
exact initialized-prefix induction rather than one verifier state per push.
It conservatively forgets exact element values. On native hosted Windows
virtual byte arrays, both backends lower the whole loop to one bulk byte fill
with a single capacity/commit check. The contiguous writes use hosted native
memset through the compiler-private provider. No heap or trust dependency is
introduced. Other shapes retain ordinary verified lowering.

Runtime-sized bounds with an immutable count and zero starting prefix preserve
the exact symbolic length. For scalar integer expressions depending only on
the loop index or immutable locals, ordinary arithmetic checks run on an
arbitrary symbolic iteration. Both backends hoist virtual prefix commitment
outside the loop and keep the varying element stores inside. Fallible writes
when capacity cannot be established conservatively retain facts shared by
success and refusal; pop invalidates stale views.

For native hosted Windows and Apple Silicon C, supported data-stack arrays now reside in each
activation's private storage: actual call-frame arrays for up to 4 KiB each
and a 16 KiB aggregate frame-data budget; larger or excess locals use the
exclusive virtual region provider. The checker permits reentry only for
these guaranteed private layouts. Fixed targets and unsupported high
alignments keep the existing static-region restriction. Direct recursion, native export and aggregate frame spill were exercised on
all four Windows backend/profile combinations and Apple Silicon C dev/release.
On Apple Silicon, the compiler-produced virtual, huge-capacity, bulk, dynamic
bulk, varying, activation and inferred examples verify without trusted or
unchecked operations. Fourteen native C executables run source-free after
removing the private build/cache. Large examples link actual mmap, mprotect
and munmap, and no tested executable imports malloc/calloc/realloc/free.
The 2 GiB extent is virtual address reservation; only initialized prefix
pages are made accessible on demand. Actual physical residency remains the
OS decision, not a promised committed-RAM amount. A same-OS/ABI unnamed
external SDK and freestanding target retain fixed backing. The typed/native
cache identities now include the private activation choice to prevent reuse
of an incompatible backing projection. Linux, Apple ARM Cranelift and
external Apple virtual-stack capability are not enabled by this change.

`clear()` resets an ordinary growable array to zero length, preserving the existing storage and requiring no allocation. A nonempty clear invalidates prior views before any element slot may be reused. The same method works on explicit heap arrays of supported Copy elements and preserves reserved capacity. Inferred local capacity recognizes unconditional resets, including in bounded linear loops.

Ordinary fixed arrays and fully initialized, pointer-free Copy records also share native frame storage after independent verification. Equal typed values from 32 bytes through 16 KiB can share a slot when lexical Live/End lifetimes cannot overlap. The optimizer performs this transformation before compacting away lifetime markers. Address-exposed, whole-object escaping, partially initialized, owning and incompatible values remain distinct; trust-instrumented builds keep the original storage. Both C and Cranelift consume the same verified rewrite. This is physical storage reuse, not a new collection or a change in value semantics.

`truncate(n)` shortens a built-in local `[T]` or explicitly owned `@[T]` of supported Copy elements to `min(len,n)`, preserving capacity and requiring no allocation. The verifier retains old views when it proves the call cannot shorten the array (including `truncate(array.len())`); a possible shrink invalidates preexisting views, and subsequent accesses need bounds proof for the new initialized prefix. A known requested length within the current prefix remains exact. The same operation works on freestanding data-stack arrays.

Literal truncation in straight-line code and unconditional bounded push/pop/truncate loops also tightens inferred data-stack reservations. The last truncation bounds future loop entry, and a total-append bound avoids oversizing for high truncation limits. For example, 100 iterations that each push one `u32` then truncate to four reserve five elements (20 bytes), not 100; the normal verifier still checks the actual capacity and initialized prefix. Conditional truncations do not receive this credit.

`remove(index)` returns `Option<T>` for a local `[T]` or explicit heap `@[T]` of supported Copy elements. An existing element is returned and the remaining initialized elements shift left in order; capacity is unchanged, with no allocation. An out-of-range index returns `None`; if the compiler proves the index is out of range, existing views remain valid. Possible removal invalidates old views and requires new bounds proofs. The C backend works without a hosted library; the Cranelift backend moves an overlapping suffix safely.
