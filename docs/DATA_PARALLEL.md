# Data-parallel Hue: staged implementation

This work is standalone. The math records are implemented in [std::math](STANDARD_LIBRARY.md#fixed-size-math). The reference layout and arithmetic examples run as ordinary Hue. The compiler now implements the narrow directive forms below.

## Separation of concerns

- `Vec3` is a mathematical value with three `f32` components. `IVec3` and `UVec3` have `i32` and `u32` components. A matrix stores rows and can multiply a column vector. None of these types promises vector registers, alignment beyond its own fields, or a C ABI.
- `#[simd(4)]` requests four-lane execution of one loop. It does not change the layout of a type or a container.
- `#soa` changes how an array stores records. It does not vectorize any computation. Without the directive an inline array of records stays array-of-structs (AoS).

## Strict SIMD

Place the directive on a function containing exactly one counted add loop, as in [the runnable example](../examples/simd/main.hue):

    #[simd(4)]
    fn add(a: [f32; 5], b: [f32; 5], out: &mut [f32; 5]) {
        for i in 0..5 {
            (*out)[i] = a[i] + b[i];
        }
    }

The first version accepts equally sized fixed arrays of 4 to 1,048,576 floats, with by-value inputs and a mutable output. By-value inputs rule out dependencies between lanes and writes to the output. The compiler verifies the original scalar Hue body before lowering. On hosted x64 Windows and Linux, C and Cranelift emit four-lane packed operations, then handle the tail one element at a time. Loads/stores require only normal f32 alignment. If the width, body, or target is unsupported, the compiler rejects the directive rather than silently running scalar.

The [slice-ref form](../examples/simd_slices/main.hue) does not copy the input arrays. The output view determines the exact count; both inputs must be at least that long.

    #[simd(4)]
    fn add(a: &[f32], b: &[f32], out: &mut [f32])
        req: [out.len() <= a.len(), out.len() <= b.len()]
        req: [Disjoint(a, a.len(), out, out.len()), Disjoint(b, b.len(), out, out.len())]
    {
        let mut i: usize = 0;
        while i < out.len() {
            out[i] = a[i] + b[i];
            i += 1;
        }
    }

For the exact independently verified SIMD loop and complete-view disjointness contracts, the C backend uses a block-local restricted destination pointer; it does not mark arbitrary mutable references exclusive. Both input views may overlap each other. The output must be separate from each supplied input view; pass narrower subslices to prove separation only for the elements being read. Adjacent views of one allocation work. Shifted overlap could make a scalar write feed a later lane, so Hue rejects it at the call rather than changing the result or adding a runtime fallback. Lengths below four have no packed group, and an empty output does not touch any elements. The supported body is exactly the zero-based unit-step loop above; arbitrary loops, reductions and other arithmetic remain outside this directive.

For an [in-place add](../examples/simd_in_place/main.hue), use one writable slice ref for both the read and write of each destination lane:

    #[simd(4)]
    fn add_to(src: &[f32], out: &mut [f32])
        req: [out.len() <= src.len()]
        req: [Disjoint(src, src.len(), out, out.len())]
    {
        let mut i: usize = 0;
        while i < out.len() {
            out[i] = out[i] + src[i];
            i += 1;
        }
    }

The read of `out[i]` and the write to `out[i]` can't change any other lane's result. The separate `src` still needs to be disjoint from the destination, and the destination must already be initialized. Hue rejects a neighboring-lane read or an overlapping second view for these kernels rather than assuming all writable refs are exclusive.

The [scalar reference](../examples/simd_reference/main.hue) puts the same rounding-sensitive values inside the first two four-lane groups and the tail. A separate multiplication and addition produces zero; an FMA produces −2⁻⁴⁶. The current scalar fixture checks lengths 0, 1, 3, 4, 5, 8 and 11, including untouched elements after the logical end. The future directive acceptance suite will compare scalar and vector results at those lengths and at 1,003, and check emitted instructions to make sure strict mode produced a vector loop. Include rejection tests for a shifted overlap, unproven bounds and an unsupported target. This isn't a benchmark yet.

## Automatic direct-backend bitwise maps

On hosted x64 Cranelift release builds, no directive is needed for an
independently verified, exact in-place unsigned slice map:

    fn mask_words(values: &mut [u32], mask: u32) -> i32 {
        let mut i: usize = 0;
        while i < values.len() inv: [i <= values.len()] {
            values[i] = values[i].bit_xor(mask);
            i += 1;
        }
        0
    }

The matcher reads the actual optimized typed CFG, accepts unsigned
8-, 16-, 32- and 64-bit elements, one same-lane XOR, AND or OR with an
unchanged scalar parameter, a zero-based unit increment, and a unit or
nonnegative constant i32 return. It checks the original function summary
for verification without assumptions. It does not match conditional
operations, other memory accesses, calls, alternate strides, or combined
arithmetic. Nonmatching functions lower normally. No bounds checks or
unchecked operations are introduced.

The direct release backend uses four 128-bit groups per iteration, then
single groups, then the scalar tail. Rounding the group limit downward
prevents any access beyond the actual slice; no stronger-than-element
alignment is assumed. No AVX/AVX2 requirement is introduced. The existing
strict f32 addition directives use the same four-group release unrolling,
but retain the compact single-group loop in development. In release, the
ordinary exact two-slice in-place add or three-slice add loop is also
recognized automatically if the original verified contract proves full
output/input disjointness for every input. Inputs may alias each other;
other shapes and unknown separation retain the generic scalar lowering. This is deliberately
not a general auto-vectorizer; reductions, loop-carried dependencies, checked
integer arithmetic, other widths and CPU feature-specific scheduling need
separate proofs and benchmarks.

### Independent same-lane scalar float maps

Release Cranelift also detects exact zero-based unit-stride in-place scalar
maps of `f32` and `f64`: `values[i] = values[i] + factor`, subtraction in
that operand order, or multiplication. The constant factor is an ordinary
unchanged scalar parameter, broadcast to 128-bit lanes; no alias proof is
needed for this single writable view. The original checked body must be
independently verified (no trust/unchecked) and match the same strict CFG
and result requirements as the bitwise map. Every vector lane performs the
same single operation, with no reassociation, contraction, fast-math flags,
extra accesses or wider CPU requirement. Four vector groups, individual
vector groups and an exact scalar tail preserve the slice extent, including
zero length and misaligned-to-vector offsets. Reverse subtraction, combined
arithmetic and other shapes retain scalar lowering. Development remains
scalar. Tests compare signed zero, subnormal, infinity and finite results
bitwise, and check NaN classification (not NaN payload) on touched elements;
untouched elements are bitwise identical. The C backend is unchanged.

## Inline SoA storage

Declare a logical row and the name and capacity of its generated storage type:

    #[soa(Columns, 7)]
    struct Sample { x: u32, y: u32, tag: u32 }

[The runnable example](../examples/soa/main.hue) constructs a Columns record with fields x, y and tag, each an inline array of seven elements. The original Sample and its ordinary arrays are unchanged. Generated fields inherit visibility from the row fields; the storage type and row methods inherit visibility from the row type. Column arrays support the same checked indexing and reference operations as handwritten Hue arrays.

The generated get_row and set_row methods operate by value and require an in-bounds index. There is no borrowed row and no hidden heap storage. This version accepts nonempty concrete Hue records with direct primitive scalar fields; C-layout records, owned fields, generic row types and growable storage are not supported.

The [hand-written lowering](../examples/dense_storage/main.hue) checks field offsets and demonstrates identical row writes and column-wise results for AoS and SoA. After the directive works on both backends, measure column sweeps and all-field passes separately. A workload that touches all fields together need not benefit from SoA.

## Run the reference cases

Run these from the repository root with a compiler that uses this checkout's standard library. Adjust executable names for your host.

    hue run examples/valid/std_math.hue --backend c --release --deny-trusted-c --out math.exe
    hue run examples/dense_storage/main.hue --backend cranelift --release --deny-trusted-c --out layout.exe
    hue run examples/simd_reference/main.hue --backend cranelift --release --deny-trusted-c --out scalar.exe

On supported hosted targets, repeat each with the other backend. All three examples should exit zero. The layout and SIMD reference cases do not import std.

To run the automated reference checks, set HUE_TEST_PORTABLE_CLI to a Hue executable with its native tools, then run:

    cargo test --test native_cranelift reference -- --include-ignored

The suite covers both native backends in dev and release, as well as verifier rejection of bad bounds and layout claims. It does not exercise directive lowering.

For the compiler directive tests (including native runs when the same environment variable is set):

    cargo test --test native_cranelift directive -- --include-ignored
    cargo test --test native_cranelift slice_simd -- --include-ignored
    cargo test --test native_cranelift in_place_simd -- --include-ignored
