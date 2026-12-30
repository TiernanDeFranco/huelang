# Explicit value-generic functions

A regular, synchronous function may declare a value parameter after its
type parameters. The value controls fixed-array layout, repeat expressions,
contracts and ordinary branches without a runtime value argument.

    fn duplicate<T: Copy; N>(input: [T; N]) -> [T; N * 2] { ... }
    let a: [u8; 4] = duplicate::<2>(input);

See ops.hue and main.hue for a runnable cross-module example that specializes
two lengths, checks a value-dependent precondition, and calls a value-only
function. Both C and Cranelift execute the same program. The ordinary
N <= 4 branch becomes a constant during optimization. The value may also be inferred from the semantic type of the first fixed-array
argument: `duplicate(input)` and `at(&input, 1)`. A returned fixed array can
select the next specialization, e.g. `duplicate(duplicate(input))`. The value
remains compile-time only; type inference selects T. Value-only functions or
values not determined by the first array argument still use explicit syntax.
No implicit heap, trust, or unchecked access is needed.
