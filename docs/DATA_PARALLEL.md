# Data-parallel Hue: staged implementation

This work is standalone. The math records are implemented in [std::math](STANDARD_LIBRARY.md#fixed-size-math). The layout and arithmetic examples below run as ordinary Hue. Directive syntax in this document is proposed, not supported yet.

## Separation of concerns

- `Vec3` is a mathematical value with three `f32` components. `IVec3` and `UVec3` have `i32` and `u32` components. A matrix stores rows and can multiply a column vector. None of these types promises vector registers, alignment beyond its own fields, or a C ABI.
- `#simd[4]` requests four-lane execution of one loop. It does not change the layout of a type or a container.
- `#soa` changes how an array stores records. It does not vectorize any computation. Without the directive an inline array of records stays array-of-structs (AoS).

## First compiler SIMD slice

Start with a counted unit-stride loop over initialized `f32` arrays or slices. Reject the directive if bounds, lane independence, or target support cannot be established. Same-index in-place updates are eligible when no other lane observes the write. A shifted overlapping view can carry a dependency and is not eligible. Accepting a normal Hue loop as memory-safe is necessary but not sufficient to vectorize it.

Use native four-lane operations on supported x64 targets in both backends. Keep the scalar tail for lengths not divisible by four. A later explicit portable mode can allow scalar lowering on unsupported targets; the strict spelling must never silently ignore the request. Use unaligned-safe memory operations unless alignment is proven. Keep lane-local arithmetic in source order and do not contract a multiply and add into an FMA without explicit permission. Reductions, scatter/gather, and integer overflow policies are not part of the first slice.

The [scalar reference](../examples/simd_reference/main.hue) puts the same rounding-sensitive values inside the first two four-lane groups and the tail. A separate multiplication and addition produces zero; an FMA produces −2⁻⁴⁶. The current scalar fixture checks lengths 0, 1, 3, 4, 5, 8 and 11, including untouched elements after the logical end. The future directive acceptance suite will compare scalar and vector results at those lengths and at 1,003, and check emitted instructions to make sure strict mode produced a vector loop. Include rejection tests for a shifted overlap, unproven bounds and an unsupported target. This isn't a benchmark yet.

## First compiler SoA slice

Apply the directive to fixed-capacity storage of plain records with inline Copy fields. Preserve the ordinary record and AoS types. Give each field its own inline array, preserving first-field order, natural alignment and exact capacity. No hidden allocation, and no special alignment or C ABI implied.

Give callers checked column views and by-value row reads and writes. Never fabricate an `&Sample` into a column store: no complete `Sample` lives at a single address there. A column write must respect Hue's ordinary lifetime, bounds and access checks. Construction, size and address queries must distinguish the physical storage from the logical row type. Growable storage and borrowed row fields are out of scope for the first implementation.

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
