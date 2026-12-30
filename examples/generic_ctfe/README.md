# Compile-time execution of concrete generic functions

    fn choose<T: Copy>(first: T, second: T, pick_first: bool) -> T {
        if pick_first { first } else { second }
    }

    let answer = #choose[17, 25, false];

The typed compile-time evaluator specializes the concrete Copy argument
and executes the ordinary function's checked control flow. The example
also folds a generic optional helper, nested generic calls, a value-generic
loop, and a function with explicit pre/postconditions.

Every reached instruction and contract is checked with the existing
verifier. Calls with unsupported aggregate, pointer or heap effects,
runtime-local inputs, or excessive recursion reject compilation. The
per-evaluation instance map avoids repeatedly cloning an identical
concrete generic body, while the existing stage cache tracks the original
typed callees and invalidates on transitive edits. No runtime staged calls
are emitted.

Current support is concrete scalar and optional values, not arbitrary
types or embedded compile-time blocks inside generic callees.
