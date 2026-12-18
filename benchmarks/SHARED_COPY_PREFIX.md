# Shared dev copy_prefix

This trial shares the Cranelift dev body of the stock, verified
`std::memory::copy_prefix<T: Copy>` for plain scalars and padding-free
records. Call sites still carry a concrete type for proof and a concrete
stride for code generation. The shared body copies the verified byte
range without allocating. Empty copies return zero without calling
`memcpy`. Padded and unsupported types, changed std source, and cases
without at least two eligible instances retain the original lowering.
Release and the C backend are unchanged.

## Windows x64 result

Baseline: `049dbf3`. i9-9900K; rustc 1.100.1; debug-built Hue compiler
without debug symbols. Both builds used the same fixture and flags.
A persistent in-process Hue session alternated an input literal in the
caller, eight warm-ups then 60 timed edits. Each arm ran twice in
baseline/candidate/candidate/baseline order. Figures below average the
two per-arm medians. Times stop at the object file, before linking.

| Fixture | Edit to object | Native emission | Dev object | Dev copy bodies |
| --- | --- | --- | --- | --- |
| Five types | 16.59 → 14.15 ms | 13.61 → 11.10 ms | 2,294 → 2,199 bytes | 5 → 2 |
| 29 types | 86.74 → 64.75 ms | 74.69 → 52.50 ms | 13,662 → 11,575 bytes | 29 → 2 |

The two remaining bodies are one shared copy and the padded-record
fallback. Both release object pairs matched byte for byte. All eight
objects (both fixtures, profiles and compiler revisions) linked with
MSVC and returned exit code zero on Windows. The behavior fixture also
covers empty copies and a 64-bit value above the 32-bit range. The
regression test checks that exposing uninitialized slots is still
rejected, and that a user-defined function with the same contracts
is not substituted.

## Repeat

```powershell
cargo test --test shared_copy_bench -- --ignored --nocapture
$env:HUE_PREFIX_SCALE = '1'
cargo test --test shared_copy_bench -- --ignored --nocapture
```

Run the same fixture and harness at the baseline in a fresh worktree
with a separate Cargo build directory. Set `HUE_PREFIX_EXPECT_SHARED`
to `0` on baseline and `1` on candidate to detect accidental reuse of
the wrong compiler. Set `HUE_PREFIX_OBJECTS` to export the dev and
release objects for linking and execution.

This measures one stock helper, not a general generics strategy,
runtime throughput, or full application build speed.
