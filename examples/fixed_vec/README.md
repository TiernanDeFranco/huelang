# FixedVec

`std::collections::fixed_vec` provides a dense inline vector with a compile-time
capacity and live length. No heap allocation, runtime capacity field, or per-slot
occupancy tag is needed. For example, `FixedVec<u32;4>` is 24 bytes and
`FixedVec<u8;8>` is 16 bytes on the verified Windows 64-bit target.

```hue
use std::collections::fixed_vec::empty;

fn main() -> i32 {
    let mut v = empty::<i32; 2>(0);
    v.push(13);
    v.push(17);
    v.at(1)
}
```

The explicit filler initializes storage at construction. To reuse initialized
data, use `from_array::<T; N>(array, live_len)`. The live prefix is protected by
the record invariant; backing slots are private. Proven `push` and `at` have
caller preconditions rather than runtime bounds checks. Fallible `try_push`,
`get`, `replace`, `pop`, `swap_remove`, and `truncate` guard their inputs and
preserve the vector on refusal; swap-remove is unordered. All listed operations
are O(1), except initialization of the backing array. This is a Copy-element
collection; it does not yet implement uninitialized trailing storage or
ownership-bearing payloads.
