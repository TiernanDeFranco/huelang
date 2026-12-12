# Verified manual storage

`std::alloc` provides ordinary source types for reserving initialized storage. `Allocator` describes the allocation-free reservation interface. A method can return a reservation for a request of 1–64 bytes, or `None`. The verifier checks the result bound and limits observable reads and writes to the receiver. [`AssetAllocator`](../examples/manual_storage/assets.hue) implements the trait with a stricter request limit. It uses the same type checking, contract inheritance, and effect analysis as other methods.

## Bump arena

`StackArena`, also exposed as `Arena`, is an inline 64-byte arena. Its four typed chunks are 16 bytes long and 16-byte aligned. `reserve` checks capacity and advances the cursor by whole chunks. The implementation proves the first address has typed alignment and uses a quantified disjointness assertion over the newly issued range. Each new chunk is disjoint from the previous occupied prefix. Refused reservations leave the cursor and backing bytes alone.

`grow` expands the last active reservation in place. Growth is strict. It keeps the start, generation, and allocated backing, and body analysis shows that it leaves the bytes untouched. Its postcondition preserves the cursor on refusal. Old copies still address their original subranges. `reset` advances a generation and rewinds the cursor. The operation refuses at generation exhaustion. Reads and writes check the generation before accessing any bytes. A reset does not clear the initialized backing, so later reservations can observe old byte values until overwritten.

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

Pass the backing slice's length to `reserve`. A zero-size or oversized request returns `None` without advancing the cursor. `reset` rewinds the cursor, rejects old regions when used with the reset state, and leaves bytes unchanged. Reads and writes also check the actual slice capacity. Keep one live cursor per backing range; copied cursors and coordinates do not attach identity to a slice or synchronize access. Reservations are byte-aligned and cannot back `@T`.

[Freestanding regression](../tests/pass/std_freestanding_scratch.hue)


## Verification boundaries

Reservations and leases are copyable coordinates relative to the explicit storage argument. They carry no reference, ownership obligation, or globally unique issuer identity. Reset and release reject stale generations within the same arena or pool. Keep coordinates with their issuing object. A coordinate applied to a different instance is checked against that instance's own bounds and generation. The result is safe byte or value access, but it may name unrelated storage. These source APIs cannot wire a custom instance into `@T` allocation or produce a typed view that outlives the backing. Allocation-specific identity, relocations, uninitialized byte blocks, general ownership transfer, and precisely branded references remain wider allocator work.

Ordinary local and caller-supplied versions check without a hosted allocator. Neither backend emits heap allocation or runtime proof code for the example. Generation comparisons are deliberate runtime state checks. [Run the example](../examples/manual_storage/README.md)

The current static initializer model is scalar-only. Pass an arena by reference across modules while its backing remains live. Persistent static arena records require native aggregate static initialization and effect support.
