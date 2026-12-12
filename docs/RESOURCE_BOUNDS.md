# Verified iteration bounds

An ordinary function can declare a compile-time cost bound alongside its contracts.

```hue
fn clear(items: &mut [i32; 3])
    cost: [Iterations <= items.len()]
{
    for i in 0..items.len() {
        items[i] = 0;
    }
}
```

`Iterations` bounds the number of entries into runtime loop bodies written directly in one invocation of this function. The count excludes work in callees and compile-time blocks. The limit may be a nonnegative `u64` literal or the length of a fixed array parameter, including a fixed array view.

The checker sums supported loop bounds. A half-open range with static endpoints contributes `max(end - start, 0)`. Iteration over a fixed array contributes its fixed length. Early exits, branches, and unreachable source loops may make the actual count smaller. The checker includes them in the upper bound.

Hue lowers each supported loop using an internal counter that source code cannot rebind. Normal completion and `continue` advance that counter. A break or return can stop the loop early. The fixed length of an inline array remains the same even if its values change. Memory accesses, arithmetic and lifetime obligations inside the loop still pass the ordinary verifier.

Nested loops, dynamic bounds, `while`, and `loop` produce `HUE-K001` for a declared cost. A structural bound that exceeds the declared limit produces `HUE-K002` with the computed bound and a contributing loop. These are unproven obligations. The bound adds no runtime counter and says nothing about execution time or callee work.

Symbolic induction can verify a dynamic `while` loop's memory and arithmetic operations. Resource clauses still use the structural bound above. [Counted loop proof rules](SYMBOLIC_LOOPS.md)
