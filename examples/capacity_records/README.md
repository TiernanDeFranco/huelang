# Capacity-generic records

A capacity can be part of a record's nominal type and native layout:

```hue
struct Buffer<T; N> { data: [T; N] }

fn main() -> i32 {
    let buf: Buffer<i32; 3> = Buffer { data: [1, 2, 3] };
    buf.data[2]
}
```

The source template is specialized only for requested integer extents.
Value-only declarations use `struct Workspace<; N>` and concrete types
such as `Workspace<4>`. Fixed array extents can contain checked arithmetic
over the capacity. Field-only invariant predicates may reference the capacity
constant and are checked for each specialization.

Construction uses the expected concrete record type, just as for ordinary
generic records. Invalid or ambiguous layouts, incompatible capacities,
invariant failures and inaccessible fields are rejected. This release accepts
one capacity and at most one Copy type parameter. Literal extents are 1–4096,
subject to the existing record layout budget; no runtime size or tag is stored.
Generic capacity impls, symbolic capacity expressions at type application,
and capacity inference from constructors are not supported yet.
