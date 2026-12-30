# Runtime requirements

`req: [condition] else { ... }` is a checked entry condition on an ordinary
synchronous Hue function. If the condition succeeds, its facts are available
throughout the successful path until invalidated, just as with a normal
`if`. If it fails, the function runs the fallback and does not enter the main
body. Returning `None` is one way to expose failure. Use `else panic` to
terminate before entering the body instead.

```hue
fn get(xs: &[i32], i: usize) -> Option<i32>
    req: [i < xs.len()] else { return None; }
{
    Option::Some(xs[i])
}
```

The example's fixed-size caller has a constant index and a statically
known slice length. The native backends send that call to an internal
specialization without the entry check. The general entry still has one
guard. The first-half write demonstrates a stronger condition, `i < 2`:
the array type supplies the actual bounds, while the requirement restricts
the accepted indices. Both paths are verified, including any `ens` promises
on paths that return.

Entry specialization currently handles unsigned comparisons over literal
arguments and statically sized arrays. Other conditions still use verified
control flow and may be simplified inside a function, but not every
caller-side proof selects a specialization. Existing `req` without an
`else` remains proof-only. Memory predicates such as `Initialized` and
`Disjoint` do not turn into unchecked runtime assumptions.

## Local guards

Use `#check` for a terminating guard partway through a function.

```hue
fn selected(values: &[i32; 4], index: usize) -> i32 {
    #[check(index < 4)];
    (*values)[index]
}
```

The index is proven on the continuing path. The condition itself must be
safe to evaluate. Replacing it with `(*values)[index] > 0` would try to
use the index before establishing the bound.
