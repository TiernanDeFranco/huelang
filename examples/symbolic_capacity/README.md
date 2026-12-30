# Symbolic capacity applications

```hue
struct Buffer<T; N> {
    data: [T; N]
}

fn new<T: Copy; N>(value: T) -> Buffer<T; N> {
    let buffer: Buffer<T; N> = Buffer { data: [value; N] };
    buffer
}

fn grow<T: Copy; N>(value: T) -> Buffer<T; N * 2> {
    new::<T; N * 2>(value)
}
```

A checked compile-time expression can appear in a capacity argument. Mixed
types use `Buffer<T; N * 2>`; a value-only symbolic argument uses the explicit
semicolon, for example `Workspace<; N + 1>`. Existing `Workspace<4>` syntax
continues to work for literal values. Nested records may use the enclosing
record's capacity in their field type. The resolver specializes the dependent
storage records transitively, with bounded work, before verification.

Runtime locals cannot determine record layout. Each concrete nominal type
has the usual exact layout, checked fields and invariants. Recursive inline
layouts and runaway specialization are rejected. Value inference directly
from a capacity-record argument and capacity-generic impl methods remain
separate features.
