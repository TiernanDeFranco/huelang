# Inline Buffer

[Model](model.hue) declares a generic buffer with four physical slots,
a configurable capacity and one initialized prefix. [Methods](ops.hue)
prove append, read, truncate and dense removal. [Main](main.hue) exercises
a live slice across truncation and reuse, two removals down to empty,
and a padded record. A zero exit means the value comparisons passed.

Run from the Hue repository root.

```sh
hue verify examples/inline_buffer --clean --audit --deny-trust --deny-unchecked
hue ir examples/inline_buffer --cranelift --release
hue run examples/inline_buffer --backend c
hue run examples/inline_buffer --backend cranelift --release
```

The initialized range is `0..len`. Appending checks spare capacity at
compile time. Write the new element before publishing its length.
Truncation leaves the old bytes in place. An existing slice can see them
change when the slot is reused. The erased assertions in `main` prove the
inserted and removed values, the surviving row, the old slice's updated
element and both fields of the padded row.
The separate `compare_values` test function takes ordinary inputs so
the verifier cannot fold its decisions using facts from `main`. The
native regression passes it a stale value in a private copy and expects
exit 2. The buffer methods themselves contain no test instrumentation.
The std helper independently proves the return, replacement and retained
tail with [entry snapshots](../../docs/CONTRACTS.md#slice-element-snapshots).
Its [write limit](../../docs/CONTRACTS.md#slice-write-limits) also confines
all stores to the removal index, even on a view into a larger array.
The [method contracts](../../docs/CONTRACTS.md#initialized-record-fields)
limit append to the entry length and removal to its input index. The
replacement guarantee applies only while the hole is still live.
The independent native stress tests compare every surviving row.
See [record invariants](../../docs/RECORD_INVARIANTS.md#initialized-inline-prefixes).

An index proved live before a push stays live after it. This caller can
use both methods with symbolic lengths. The checker also proves that the
return value came from the selected original row.

```hue
fn insert_and_read<T: Copy>(b: &mut Buffer<T>, item: T, keep: usize) -> T
    req: [keep < (*b).len, (*b).len < (*b).capacity]
    ens: [CopiedFrom(result, old((*b).data[keep])),
          WritesOnly((*b).data, old((*b).len)),
          CopiedFrom((*b).data[old((*b).len)], old(item))]
{
    b.push(item);
    b.read(keep)
}
```

## Linux x86-64 via the C backend

The [external target](linux-x64.toml) invokes `zig cc` for compilation
and linking. Review the file and use Zig on PATH. No additional platform
capabilities are requested. This target uses a hosted C runtime.

```sh
hue verify examples/inline_buffer --target examples/inline_buffer/linux-x64.toml --deny-trust --deny-unchecked
hue build examples/inline_buffer --target examples/inline_buffer/linux-x64.toml --out target/inline-linux --release
```

Run the ELF executable in Linux. On Windows with Ubuntu 24.04 in WSL,
from the repository root, run
`wsl -d Ubuntu-24.04 --exec ./target/inline-linux`.
The Windows C and Cranelift runs use the host target.

To repeat the Linux differential tests, create a temporary directory,
write a `hue.toml` with `name = "element_trials"` and copy
[`std_stress_elements.hue`](../../tests/fixtures/std_stress_elements.hue)
into it as `main.hue`. Pass that directory as the project to the same
commands above. Repeat with [the dense workload](../../tests/fixtures/std_stress_dense.hue).
The external target driver needs a manifest even for a single source file.

For failures, change `words.read(1)` to `words.read(2)` or try
`words.len += 1;` without a write. The former violates a call requirement.
The latter would expose an uninitialized element. Run
`cargo test --locked --test inline_prefix --test inline_write_limits --test inline_prefix_cache --test slice_writes`
for those regressions and the [stress matrix](../../docs/STANDARD_LIBRARY.md#fast-paths-and-their-tests)
for differential checks of dense removal.
