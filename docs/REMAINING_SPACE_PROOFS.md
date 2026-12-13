# Remaining-space proofs

## What changed

These are the same inputs on both compilers. The baseline is the local pub-visibility revision `3e40a3c` over `b245d1a`. The checker changes end at `c64c49c`. The [runnable example](../tests/pass/remaining_length.hue) has no inferred caller requirements.

| Source | Before | After |
| --- | --- | --- |
| `if a <= data.len() && b < data.len() - a { return data[a + b]; }` | HUE-M007 at the sum | Proved |
| `if a > data.len() { return 0; } let room = data.len() - a; if b >= room { return 0; } data[b + a]` | HUE-M007 at the sum | Proved |
| `if a <= data.len() && b <= data.len() - a { return data[a..a + b].len(); }` | HUE-M007 at the end | Proved |
| `if b < available { return data[a + b]; }` after a checked call returning the remaining length | Lost the relation to the slice | Proved |
| `data[end(data, a, b)]` inside the first guard | Could not establish the helper's remaining-space requirement | Proved |

The first comparison makes the subtraction safe. For unsigned values, adding the start back yields a sum between the start and the limit. The limit itself fits the type. Strict comparison rules out equality with the limit, including when the slice is empty. Neither expression evaluation nor code generation changes.

The checker keeps a bounded set of checked expressions keyed by type and evaluated operands. A local copy keeps its value identity. Control-flow compaction remaps retained identities alongside the order facts. A true conjunction refines its left side before reconstructing the right side. A checked helper's exact equality can identify the same subtraction or sum, using the actual view length. An ordered comparison can also retain an inline call's evaluated result without executing the call twice.

## Rejection checks

The [paired tests](../tests/remaining_length.rs) compare fresh and incremental diagnostics, including the failing source span.

- Changing `<` to `<=` permits a one-past-end read. HUE-M001 requires `(a + b) < data.len()`.
- Subtracting first requires `a <= data.len()` at that point. A later guard arrives too late.
- Replacing an operand, including through a writable alias, requires fresh proof. A saved copy of the old sum remains valid for its original view.
- Switching views, dropping a return guarantee or weakening equality in the unsafe direction loses the corresponding proof.
- Capacity alone leaves an unwritten slot uninitialized (HUE-M002). A view of expired storage still fails the lifetime check (HUE-M003).
- Signed subtraction and each parenthesized intermediate still need their own representability proofs.

## Verification

On Windows x64, `cargo test --locked --no-fail-fast -j 5` passed 759 tests with 80 opt-in tests skipped. The focused run passed 51 tests with 3 skipped. Both runs include the new proof cases.

All 80 opt-in tests passed in a separate run with `cargo test --locked --no-fail-fast -- --ignored --test-threads=1` (839 total). The first opt-in attempt lacked header tools and fixture paths, and one concurrent test hit a file collision. The successful run used the same compiler binary staged with this checkout's standard library and the local portable LLVM tools, a copy of the three-platform score fixtures and a cached Cosmopolitan 4.0.2 SDK in WSL. No installed CLI was changed.

A separate generated check exercised 128 pairs across `u8`, `u16`, `u32` and `usize`, both comparison directions, both sum orders, and four guard forms (conjunction, early exit, nested checks and a local). All 128 strict cases proved `i < n`. All 128 variants allowing equality failed that assertion with HUE-M009.

Built and executed the example on C and Cranelift in both dev and release. All four programs exited 0, including checks for empty slices, exact ends, subslices and maximum `usize` inputs. Across all four configurations the three edits below failed the build before producing a binary.

| Edit | Diagnostic |
| --- | --- |
| Allow `b == data.len() - a` in the read guard | HUE-M001 |
| Put the subtraction on the left of `&&` | HUE-M007 |
| Assign the length to the checked second operand before adding | HUE-M007 |

### Checker time

Both compiler binaries were built with `cargo build --locked --bin hue` in the dev profile. Each input was byte-identical between runs. Measured the CLI's `verify_ms` field with `verify --clean --timings --repeat 41 --json`. Six rounds alternated compiler order, omitting each first sample. Each cell reports median / p95 in milliseconds over 240 fresh checks with zero verification cache hits.

| Input | Baseline | Updated |
| --- | ---: | ---: |
| [Contract calls](../examples/contract_calls.hue) | 0.2079 / 0.2409 | 0.2082 / 0.2622 |
| [Slice selection](../examples/memory_relationships/selection.hue) | 0.2589 / 0.2990 | 0.2622 / 0.2964 |
| [Remaining space](../tests/pass/remaining_length.hue) | 1.2470 / 1.3378 | 1.2325 / 1.4230 |

The first two inputs pass on both compilers. The last goes from rejection to successful proof, changing the work performed. The timings cover verification only. These small samples do not establish a general speedup.

## Open case

This safe form still reports HUE-M007 at the sum.

```hue
fn room(data: &[u8], a: usize) -> usize
    req: [a <= data.len()]
    ens: [result == data.len() - a]
{ data.len() - a }

fn read(data: &[u8], a: usize, b: usize) -> u8 {
    if a <= data.len() && b < room(data, a) { return data[a + b]; }
    0
}
```

The right operand of `&&` runs in a temporary state. Its call result has an identity local to that state. Carrying it out requires preserving the evaluated result only along edges where the call ran, remapping live identities and respecting effects. Replaying the call or importing the temporary state on every edge would be unsafe.

Split the guard to keep the call result on the evaluated path. No extra contract is needed.

```hue
if a > data.len() { return 0; }
if b >= room(data, a) { return 0; }
data[b + a]
```

### A one-sided helper guarantee

Changing only the [example's end helper](../tests/pass/remaining_length.hue) to `ens: [result <= a + b]` preserves a useful inequality. Under the strict guard, `result <= a + b < data.len()` is sufficient for an unsigned index. The checker still reports HUE-M001 at `data[i]` for `let i = end(data, a, b)`. An explicit `if i < data.len()` works.

Transferring this inequality needs directional relations across the call boundary. The result might be smaller than `a`, so it cannot inherit the sum's lower bound or identity. The reverse inequality `result >= a + b` is insufficient for the read. The paired tests reject that direction.
