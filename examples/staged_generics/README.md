# Compile-time control in generic code

Run `hue run examples/staged_generics`. The example exercises `i32` and
`bool` through two generic paths:

- `last_of_three<T: Copy>`: `#for i in 1..LANES` emits a copy from
  index 1 and another from index 2. There is no runtime induction variable
  or loop branch. The caller still has to prove the slice length.
- `Select`: one array implementation specializes to read slot 1 for
  `[i32; 2]`, slot 0 for `[bool; 2]`, and slot 2 for `[bool; 3]`.
  The two-element cases prove that specialization depends on element layout
  as well as extent. Slot 2 would be out of bounds for either two-element
  array; that arm is not type-checked or emitted for them.

This first version accepts scalar literals, named constants, fixed-array
lengths, concrete layout queries, and compile-time range indices. Range
arithmetic can live in a named constant. Macro expansion still runs before
this selection. A runtime condition or range
reports an error instead of generating runtime dispatch. A range is
half-open, has a function-wide expansion limit, and cannot use loop
invariants. The generated code is still checked normally: asking for
four reads from a three-element slice fails at compile time.

Type comparisons such as `#if T == i32` in standalone generic functions,
`#match`, and `#for` over reflected fields are not implemented yet.
