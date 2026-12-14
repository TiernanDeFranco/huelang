# Verified manual storage

`std::alloc` provides ordinary source types for reserving initialized storage. `Allocator` describes the allocation-free reservation interface. A method can return a reservation for a request of 1–64 bytes, or `None`. The verifier checks the result bound and limits observable reads and writes to the receiver. [`AssetAllocator`](../examples/manual_storage/assets.hue) implements the trait with a stricter request limit. It uses the same type checking, contract inheritance, and effect analysis as other methods.

## Bump arena

`StackArena`, also exposed as `Arena`, has 64 bytes of inline backing plus a cursor and generation. Its four typed chunks are 16 bytes long and 16-byte aligned. `reserve` rounds the start up to the next chunk boundary and records the exact byte end. A one-byte request followed by a 48-byte request fills the arena. Their start offsets are 0 and 16. Zero bytes or a request that would exceed capacity returns `None` without changing the cursor or backing. The implementation proves alignment and disjointness from the occupied prefix.

`grow` takes a larger total length for the last reservation. Keep the returned reservation for further growth. For example, after growing from 1 to 16 bytes, the original copy can still read and write byte 0. Passing it to `grow` again returns `None`, even though both lengths use the same chunk. Growth preserves the start, generation and backing bytes. Refusal preserves the cursor too. `reset` advances the generation and rewinds the cursor. It refuses at generation exhaustion. Reads and writes reject old generations. Later reservations can observe previous byte values until overwritten.

```hue
use std::alloc::arena;
use std::alloc::read;
use std::alloc::reserve;
use std::alloc::write;

fn label() -> Option<u8> {
    let mut scratch = arena();
    let candidate = reserve(&mut scratch, 12);
    if candidate == None { return None; }
    let region = candidate.inner();
    if !write(&mut scratch, region, 5, 42) { return None; }
    read(&scratch, region, 5)
}
```

## Pool and fixed buffer

`std::alloc::pool::Pool` provides four `u64` slots. `allocate` either initializes a vacant slot or refuses without a write. `release` clears a matching slot and advances its generation. Slots retire at generation exhaustion. A stale lease returns `None` on read and `false` on release, including after slot reuse.

`FixedBuffer` holds a 32-bit cursor for caller-owned initialized bytes. `reserve_bytes` checks that a nonempty reservation fits both the supplied backing slice and the cursor's range. It returns the proposed exclusive end. The caller can use the old cursor and new end to form a checked slice and then commit the end. This API promises byte alignment. Backing with stricter alignment can use typed storage.

## Caller-backed scratch arena

`std::alloc::scratch` provides a byte arena over initialized storage supplied by the caller. Unlike the inline 64-byte `StackArena`, the caller chooses the capacity, up to the 32-bit coordinate limit. Unlike the low-level `FixedBuffer` cursor, this API commits successful reservations itself and tracks reset generations.

```hue
#target[freestanding]
use std::alloc::scratch;

fn first_byte() -> Option<u8> {
    let mut bytes: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 0];
    let mut arena = scratch::new();
    let packet = scratch::reserve(&mut arena, bytes.len(), 6);
    if packet == None { return None; }
    let region = packet.inner();
    if !scratch::write(arena, &mut bytes, region, 0, 42) { return None; }
    scratch::read(arena, &bytes, region, 0)
}
```

Pass `backing.len()` to `reserve`. It sees only the supplied capacity. An overstated capacity can advance the cursor beyond the actual slice. Zero size, an end past capacity, or an end above 4,294,967,295 returns `None` without advancing it. Reads and writes require the entire region to fit the actual slice, even for index 0. A rejected write returns `false` and leaves the bytes unchanged.

Keep one live cursor per backing range. `reset` rewinds the cursor and invalidates old regions against the updated state. It leaves bytes unchanged. A copied cursor retains its own generation. Neither cursors nor regions identify the backing slice. Reservations guarantee byte alignment only. Use `StackArena` for 16-byte-aligned starts. Neither API creates an `@T` owner.

If `HUE-M004` reports a returned slice of local storage, follow the related notes to the backing declaration, slice creation and scope exit. Keep the buffer in the caller, pass a mutable slice to the helper and return a count. Form the slice in the caller after checking the count. For `HUE-M003` on a view used after scope exit, move the access inside the backing's lifetime. Resetting a manual arena checks coordinates at runtime, separately from these pointer diagnostics.

[Freestanding regression](../tests/pass/std_freestanding_scratch.hue)


## Verification boundaries

Reservations and leases are copyable coordinates relative to the explicit storage argument. They carry no reference, ownership obligation, or globally unique issuer identity. Reset and release reject stale generations within the same arena or pool. Keep coordinates with their issuing object. A coordinate applied to a different instance is checked against that instance's own bounds and generation. The result is safe byte or value access, but it may name unrelated storage. These source APIs cannot wire a custom instance into `@T` allocation or produce a typed view that outlives the backing. Allocation-specific identity, relocations, uninitialized byte blocks, general ownership transfer, and precisely branded references remain wider allocator work.

Ordinary local and caller-supplied versions check without a hosted allocator. Neither backend emits heap allocation or runtime proof code for the example. Generation comparisons are deliberate runtime state checks. [Run the example](../examples/manual_storage/README.md)

The current static initializer model is scalar-only. Pass an arena by reference across modules while its backing remains live. Persistent static arena records require native aggregate static initialization and effect support.
