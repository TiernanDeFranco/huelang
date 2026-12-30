# Inferred capacity-record arguments

An argument already carries its compile-time capacity in its nominal type:

```hue
struct Buffer<T; N> { data: [T; N] }

fn last<T: Copy; N>(buffer: &Buffer<T; N>) -> T {
    buffer.data[N - 1]
}

fn main() -> i32 {
    let b: Buffer<i32; 4> = Buffer { data: [1, 2, 3, 4] };
    last(&b)
}
```

The caller can omit both type and value arguments. The resolver matches
the exact defining record and selected capacity, not matching field layouts.
Nested capacity records and ordinary generic wrapper types propagate their
type argument shapes. A computed capacity such as `N * 2` participates in
the existing checked, bounded unique-solution inference engine. A direct
capacity binding needs no search. Conflicts, ambiguous equations, and
unrelated nominal types still reject. No runtime introspection is emitted.
