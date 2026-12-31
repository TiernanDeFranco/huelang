# Allocator selection and owned storage

Hue supports two built-in provider selections and user-defined fixed-slot policies. `std::alloc::Heap` uses the hosted allocator and can refuse a request. `std::alloc::Refuse` always returns `None` from `try_alloc@`. Ordinary aliases can name either provider. An application record with the same spelling cannot stand in for the standard declaration.

```hue
use std::alloc::Heap;
use std::alloc::Refuse;

#[allocator(Refuse)]

@fn make(value: i32) -> Option<@i32> {
    try_alloc@(value)
}

@fn attempt() -> Option<@i32> {
    #[allocator(Heap)]
    make@(42)
}
```

Provider selection is lexical and follows this precedence.

1. The nearest block directive, including one at the start of a function body.
2. The nearest directive in the defining module or its parent modules. A dependency's module directive applies only to its own module tree.
3. The caller's provider for a direct allocating call.
4. The project-root directive, or the target default for a hosted build.

A block directive is its first statement. Leaving the block restores the enclosing selection. The executable root's directive is the project default. It is outside the module-override search, so the root's helper functions still inherit their caller's context. Foreign functions use their separately declared effects and the foreign implementation's own allocation behavior. `hue verify --json` reports the root and module selections. `hue ir` shows typed block selections.

`try_alloc@(value)` evaluates its initializer exactly once and yields `Option<@T>`. A refusal issues no allocation. The hosted provider allocates suitably aligned storage for a self-contained initialized scalar, fixed array or record in the native layout subset. The owner carries the original release responsibility across scopes and calls. Hosted-only cleanup uses direct `free` with no provider tag or dispatch table. Ordinary reference copies leave that responsibility unchanged.

Inherited hosted function bodies are checked against both success and refusal. An explicit `Refuse` scope proves a local `try_alloc@` returns `None`. The `@` call marker acknowledges a may-allocate interface. The checker records the effect of the reached request; ordinary Hue code does not need a separate `Alloc` permission clause. Trusted foreign interfaces still use audited effect metadata; their allocation permission is derived from `@fn`. The legacy hosted-success premise cannot justify an infallible operation in a `Refuse` scope or in an inherited scope that can receive that provider. Both native backends specialize direct calls before emission. Allocation-capable indirect calls under `Refuse` are diagnosed during native lowering. The fixed suite covers restored selections, refused allocation, and allocation and release on different sides of a scope boundary. [Scoped program](../examples/scoped_allocation/)

For fixed-size owned storage, request a larger initialized value before releasing the original. Refusal preserves the original allocation, initialized values, and existing views. On success, destroying the original invalidates its views. The [buffer growth example](../examples/owned_buffer_growth/) uses both paths.

Empty `@[T]` arrays allocate when the first append needs backing. A reached `try_push@` uses the may-allocate interface. A scope using `Refuse` can append into capacity that already exists. An append that needs more capacity in that scope returns `false` and preserves the original array. Hosted growth and cleanup use the same allocator family. Arbitrary runtime-selected providers and allocator instances backed by caller-supplied storage remain open. [Growable array rules](TRAIT_COLLECTIONS.md#growable-arrays)

The [manual storage APIs](MANUAL_STORAGE.md) reserve space in existing ordinary Hue values or caller-owned buffers. They have their own checked capacity, alignment, and reset rules. They do not participate in `@T` creation or destruction.

## Custom fixed-slot policy

At the executable root, select a verified plain Hue function using the same
allocator directive. The function takes three u64 arguments: requested byte
size, alignment, and a mask whose set bits identify occupied slots. It returns
an index from 0 through 63 or any larger value to refuse the request. It has no
preconditions, foreign calls, global state access or allocation. The first
implementation accepts local scalar computations and control flow.

    #[allocator(choose_slot)]

    fn choose_slot(bytes: u64, alignment: u64, occupied: u64) -> u64 {
        if bytes > 16 || alignment > 8 { return 64; }
        if occupied.bit_and(1) == 0 { return 0; }
        64
    }

The application chooses its policy. Each selected function identifies a
distinct statically reserved pool of 64 slots, sized and aligned for the
reachable concrete payload and array types. Aliases to the same function use
the same pool. Select a custom root first, then use normal module and block
directives to choose other named pools. These are static identities, not
dynamically created allocator objects. A project using custom pools cannot
select the hosted Heap provider.

The runtime checks that a chosen slot is available and atomically reserves it
before initialization. An invalid or occupied selection refuses even if a
different slot is available. The verifier checks ownership and reference
lifetimes. Owners return storage to the issuing pool regardless of the
allocator selected at destruction, including in a Refuse scope. The runtime
identifies the issuing pool from its disjoint statically reserved slot range;
owner values do not gain a wider header. Hosted-only code still uses its
existing allocation path.

Fallible try_alloc@ supports self-contained scalars, fixed arrays and records
up to 64 bytes with at most 16-byte alignment. Start a growable @[T] with @[]
and use try_push@. Its storage may grow up to floor(64 / size_of(T)) elements,
for self-contained elements within the supported layout. Empty arrays select
a pool on their first allocation. Nonempty arrays request growth from their
issuing pool, even if another pool is selected in that scope. Refuse can use
spare capacity but prevents a new request. Growth reserves a different slot,
copies the initialized prefix, and releases the old slot. A refusal leaves
length, capacity, backing address and existing contents unchanged. A
successful append follows normal Hue view-invalidation rules.

Infallible custom allocations, nonempty owning literals, shared ownership,
arbitrary memory providers and runtime-created allocator instances remain
outside this adapter. The layout checks work under a freestanding profile. The adapter runs on the
hosted C and Cranelift backends and the C-backed `x86_64-qemu` firmware target.

See the [scalar and record example](../examples/custom_slot_provider/) and
[growth and pool-identity example](../examples/custom_slot_growth/).

### Boundary for a future caller-backed provider

A named static pool does not let a local allocator instance issue an owner.
The verifier currently gives each ordinary owning allocation its own fresh
storage root. A caller-backed allocation instead occupies part of an existing
root. Modeling it as a fresh, unrelated root would incorrectly allow an alias
to the original backing to access the same bytes.

A first scoped adapter must associate each successful owner with its backing
place, exact reserved region, instance identity and storage generation.
Conflicting accesses through other references must resolve to that same
backing. Moving, destroying, reusing or resetting the backing must be rejected
while an issued owner can still use it. A local-only, nonescaping implementation
could retain the usual thin owner representation if the compiler directly
lowers each supported cleanup to the known local provider. It must reject
unsupported identity merges, return/aggregate escape, and suspension or
indirect calls before allowing them to lose the instance identity. Transfers
across abstraction boundaries additionally need issuer/lifetime summaries and
a native release context that follows the value.

The existing manual storage API is useful independently, but its copyable
reservation coordinates are not a unique ownership capability. It does not
serve as an adapter for creating an @T into borrowed backing.

## Native Apple Silicon evidence

The scoped Heap/Refuse, owned buffer growth, custom slot scalar/record and
custom slot array-growth examples run as ordinary native C development and
release executables on Apple Silicon. The private source and shared build
cache are removed before each artifact runs. The manual storage and bounded
arena fixtures are also checked this way, and the custom/manual executables
have no undefined malloc/calloc/realloc/free symbol.

A separate native O0/O2 oracle compiles the compiler-produced verified C with
only that test translation unit's allocation and entry names redirected to a
strict local observer. The observer uses actual libc storage with 16-aligned
payloads and surrounding sentinels; the generated program does not override
process allocation or require a globally injected library. Four scenarios
exercise success, first malloc refusal, first realloc refusal and second
realloc refusal. The successful aggregate append forcibly relocates the
storage; failed growth preserves the existing view and initialized contents.
The exact requests, releases and moves are asserted, including no hosted
allocation in the Refuse scope, no sentinel mutation and no live allocation
remaining. The real generated custom pool runtime separately verifies three
successful allocations/releases, one occupied-slot refusal, and a 16-aligned
record in both profiles, without host heap imports. Alignments greater than
16 remain explicitly unsupported; stale backing access and Heap selection in
freestanding remain rejected.

The same custom slot scalar and growth examples also verify and emit ordinary
x86_64-QEMU freestanding C. Apple Clang cross-compiles that exact source in
O1/O2 to ELF objects, and `llvm-nm -u` shows only internal Hue functions and
(for growth) memcpy, which the firmware driver supplies. No hosted heap or
virtual-memory symbol is present. This is cross-object evidence, not a claim
that Apple linked/booted a firmware image or ran ARM Cranelift.

Reproduce with `cargo test --locked --test macos_native_allocators -- --include-ignored --test-threads=1`.
