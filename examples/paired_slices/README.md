# Paired slices without per-element bounds checks

This example computes dot products and updates a pair of adjacent ranges in
one array. It uses ordinary Hue; no FFI, SIMD directive, or unsafe code.

| Function | What establishes safety |
| --- | --- |
| `dot_fixed` | Both types are arrays of four, and the loop visits indices 0 through 3. No contract. |
| `dot_equal` | One length comparison rejects mismatched slices before either is indexed. No contract. |
| `dot_common` | `common_count` proves that its result fits both input lengths. The caller reuses the fact without comparing lengths again. |
| `dot_window` | One guard checks a runtime offset before taking a slice. Offset equal to length is valid and leaves an empty window. |
| `accumulate` | One length comparison, plus a caller-proven `Disjoint` contract. Two non-overlapping windows can share one backing array. |

Run from the repository root with a Hue CLI that has its native toolchain:

```text
hue verify examples/paired_slices
hue run examples/paired_slices --backend c
hue run examples/paired_slices --backend cranelift
hue ir examples/paired_slices --cranelift
```

Exit status zero means the numeric, empty-input, unequal-length, and offset
cases all passed. To see what the verifier catches, remove the length guard in
`dot_equal`, remove either bound from `common_count`'s guarantee, or change
the first update's source window from `lanes[3..6]` to `lanes[2..5]`.
The last edit creates overlap even though both windows have length three.
`cargo test --test paired_slices` tests these changes independently.

The length and offset decisions that the program needs still run. The hot loops
do not add a branch per indexed access. The inferred range-loop proof is
deliberately narrow: a straight-line body with an initialized scalar
`f32` accumulator or one indexed store to an initialized scalar slice.

An input-dependent branch inside the loop body is outside this proof shape;
the compiler does not yet carry these paired bounds through that case.
