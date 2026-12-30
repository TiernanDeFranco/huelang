# InlineVec: initialize only what is actually used

```hue
use std::collections::inline_vec::InlineVec;

fn main() -> i32 {
    let mut v: InlineVec<i32; 128>;
    v.len = 0;
    v.push(42);
    v.at(0)
}
```

This variant is in-place rather than a by-value record. The capacity is
compile-time metadata. The stored length declares the initialized prefix;
the compiler proves that every read is inside it and that appending
initializes the next slot before extending the length. No filler, heap
allocation, per-element tag, or implicit zeroing of all slots is needed.

A fresh 128-element i32 vector occupies 520 bytes on Windows x64
(512 bytes of storage plus the 8-byte length). Before its first method
call, the emitted Cranelift IR initializes only the length with one store.
The 1-element variant likewise initializes only its length.

The backing fields are public because Hue currently requires visible fields
for in-place construction. Direct operations remain subject to the proof
system; use the provided methods for checked initialization and updates.
A caller cannot claim a longer initialized prefix than it has established,
read an uninitialized slot, or pass an out-of-range index to a proven method.
Elements are Copy-only; ownership-bearing items and moving the whole in-place
record by value are not supported. Fallible operations use explicit guards.
