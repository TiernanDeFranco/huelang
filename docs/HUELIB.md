# Distributing a native library

Use a source dependency when the consumer should compile your Hue. Use a
**.huelib** to distribute a prebuilt C interface. A package is either static
or dynamic. Both kinds include a C11 header and all three native targets:

| Target | Static | Dynamic |
| --- | --- | --- |
| windows-x64 | score.lib | score.dll and its score.lib import library |
| linux-x64 | libscore.a | libscore.so |
| macos-arm64 | libscore.a | libscore.dylib |

A Windows import library tells the linker how to call the DLL. It is not
the static implementation. Build the two kinds in separate directories.
If you need a single host only, stop after the native build.

For source contracts, see [preserve caller requirements and return guarantees](#preserve-caller-requirements-and-return-guarantees).

## 1. Export the interface

Save this as `score.hue`. No `main` is needed.

```hue
ffi export fn score(n: i32) -> i32 {
    n
}
```

Build on the corresponding host. Each command writes the native product and
a sibling header (the output stem plus `.h`). Windows dynamic builds also
write the import library. Use separate hosts or CI jobs, then gather the
outputs in one directory tree. The commands do not install cross SDKs.

```text
# Windows x64
hue lib build score.hue --kind static  --out windows/static/score.lib
hue lib build score.hue --kind dynamic --out windows/dynamic/score.dll

# Linux x64
hue lib build score.hue --kind static  --out linux/static/libscore.a
hue lib build score.hue --kind dynamic --out linux/dynamic/libscore.so

# macOS ARM64
hue lib build score.hue --kind static  --out macos/static/libscore.a
hue lib build score.hue --kind dynamic --out macos/dynamic/libscore.dylib
```

This producer takes a self-contained hosted Hue source entry, not a project
manifest. It checks the Hue code, generates a C interface, checks the public
header with the C compiler, and builds the native file. Extra linked
dependencies and separate C units are not handled by this producer. A
C compiler is needed to build, and an archiver for static output. The
tool overrides are `HUE_CC` and `HUE_AR`.

The generated prototype is:

```c
int32_t score(int32_t n);
```

## 2. Assemble and inspect

Packing only needs the files, not the three compilers or Cosmopolitan.
Here the two output names differ, but both packages declare the dependency
name `score`. Distribute whichever kind the consumer needs.

```text
hue lib pack score --kind static --header windows/static/score.h --windows windows/static/score.lib --linux linux/static/libscore.a --macos macos/static/libscore.a --out score-static.huelib
hue lib pack score --kind dynamic --header windows/dynamic/score.h --windows windows/dynamic/score.dll --import-lib windows/dynamic/score.lib --linux linux/dynamic/libscore.so --macos macos/dynamic/libscore.dylib --out score-dynamic.huelib
hue lib inspect score-dynamic.huelib
hue lib extract score-dynamic.huelib --target windows-x64 --out new-folder
```

For this v1 example the last command writes only `score.h`, `score.dll` and `score.lib` in a
new directory. C consumers can use those outputs directly. All four
`hue lib` subcommands accept `--json`.

An incomplete package fails instead of silently dropping a target. Checks
include native file format and architecture, archive symbol indexes, the
header's function names in each native slice, and matching Windows import
records. Keep the generated headers beside each slice: the packer compares
those interfaces with the supplied public header. For an independently built
C library, use the same naming and a UTF-8 header with one prototype per
line. Use the expected runtime names (`score.dll`, `libscore.so`,
`@rpath/libscore.dylib`). The header limit is 4 MiB and the whole package
limit is 512 MiB.

**Trust boundary:** the checksum detects corruption, not malicious code.
Symbol tables cannot prove that a supplied C prototype, struct layout,
ownership rule or effect summary describes the implementation. Review
native code and the interface, and run ABI tests on each OS. A matching Hue
compiler version is not required; a compatible native ABI is.

## 3. Import a generated Hue interface

After reviewing the binary and the interface, an application can import scalar
functions from either a **static** or **dynamic** package. For the example above,
save one package as `vendor/score.huelib`. Use this `hue.toml`:

```toml
name = "demo"
[dependencies]
score = { path = "vendor/score.huelib", trusted = true }
```

In `main.hue`:

```hue
use dep::score::lib::score;

fn main() -> i32 {
    if score(42) == 42 { 0 } else { 7 }
}
```

```text
hue lib inspect vendor/score.huelib --json
hue lock
hue check --locked
hue symbols --locked --json
hue query . score::lib::score --locked --json
hue run --locked
```

The checked package graph mounts a **virtual consumer binding** at `score.huelib/lib.hue` from the
same immutable snapshot used for linking. No sibling source file is loaded or
generated on disk. Package v1 still contains a single authoritative C header,
not a second, potentially inconsistent copy of that interface or any executable
Hue supplied by a binary publisher. The virtual module for this example contains:

```hue
export trusted ffi fn score(n: i32) -> i32 effects: [];
```

The native symbol name is the Hue import name, including when an export overrides its symbol. The ordinary package resolver
checks visibility, imports and calls. To inspect what an editor could show,
`lib inspect --json` supplies `bindings.source` and `bindings.symbols` (or
`binding_error`); `symbols` and `query` include the virtual declaration, canonical
package name, ABI and signature. This is compiler tooling, not an LSP server.
An editor should use the virtual source, not try to open a path inside the file.

**Trust is an explicit assertion, not inference from a header.** With
`trusted = true` you attest to **all** projected functions on that dependency
edge: the right symbol, signature, valid scalar inputs and results, target
calling convention and no hidden preconditions, plus the empty effects above.
This means no allocation, release, invalidation, external reads or writes to
caller-visible storage (including via aliases or shared state), reentry,
callbacks, or hidden handle or worker lifetimes. Review each implementation
you ship, including dynamically loaded code and initialization behavior.
A generated-looking header, export table or digest cannot prove that promise.
A check that calls one of these imports is `CONDITIONAL`, not proof of the
binary. Trust does not make a transitive package directly importable. A
reviewed wrapper in a source package can still expose its own interface.

Projection requires the narrow C11 header shape emitted by `hue lib build`:
named fixed-width 8/16/32/64-bit signed or unsigned integers, `float`, `double`,
and `void` results or a `(void)` argument list. It exposes C ABI types, not
original aliases or generic types. V1 has no high-level contracts. Unsupported shapes
(e.g. records, pointers, callbacks, variadics, custom preprocessing or extra
declarations) reject the **whole** generated module. No partial fallback.
Check for symbol collisions across native inputs; package resolution rejects
duplicates among declared names involving a generated import, but cannot rule
out all linker or runtime interposition. APE requires its explicit bridge.

Both the archive and the generated module have digests in `hue.lock`. Changing
the trust setting, generated declarations or payload invalidates the lock.
Verify the publisher and review changes before regenerating it.

## Preserve caller requirements and return guarantees

**Direction of generation:** the author's `lib.hue` contains the function
bodies. `hue lib build` checks those bodies and projects the public native
interface from the verified `ffi export` declarations. A plain `export fn`
is visible to Hue source dependencies; it does **not** publish a native
symbol, a C prototype or a contract table entry. A library needs at least
one `ffi export`. The archive does not redistribute the author's source.

For a complete example, see [contracted native exports](../examples/huelib_contract/README.md).

```hue
// Author's lib.hue
ffi export fn b(a: i32) -> i32
    req: [a < 10]
    ens: [result == a + 1]
{
    a + 1
}
```

The requirement justifies the addition even at the edge of the signed
32-bit domain. The producer checks the implementation's postcondition.

Use `--library` to analyze the standalone hosted source entry before
publishing it. These commands check the same native entry rules and
validate the C header and contract table in memory.

```text
hue check lib.hue --library
hue verify lib.hue --library --json
hue symbols lib.hue --library
hue doc lib.hue --library
hue lint lib.hue --library
```

`doc` includes native symbols and their obligations alongside the public
Hue API. Marked examples in `doc --test` remain independent Hue programs.
`lint --fix` rechecks proposed edits in library mode before saving them.
The other commands leave the source intact. Analysis runs without a C
compiler and publishes no artifacts. Use `hue lib build` to compile, link
and publish the library with its header and any required sidecar.

Like `lib build`, this mode takes a single `.hue` entry with the producer's
default settings. It cannot select a manifest package, add `--extern`
dependencies or assume allocation success. It is unavailable on `build`
and `run`. Without `--library`, the same scalar `req` triggers **HUE-F020**
because callers of an ordinary C entry point may supply any ABI-valid
input. Handle invalid inputs inside that entry point.

The generated library header makes the obligation visible.

```c
/* Hue contracts required: v1 */
/* Hue contract: b req: [a < 10] ens: [result == (a + 1)] */
int32_t b(int32_t a);
```

The marker refers to the **contract grammar**, not the container version.
The C ABI is unchanged. The comment does not check a C call. A C caller
must establish `a < 10` itself; expose a separate validating wrapper if
callers cannot be trusted to do that. Adding `req` does not insert a runtime
guard. `#assert` requests a proof and is not a dynamic fallback either.

For a library with supported contracts, keep each build's
`NATIVE_FILE.contracts.json` beside its native output. The producer outputs
a data-only table of symbol names, scalar argument names and types, result
types, required and ensured comparisons, and verified empty effects.
Argument references are zero-based positions. For example, `b` uses
`{"lhs":{"arg":0},"op":"lt","rhs":{"int":10}}` as its first requirement.
Use fresh output paths per target, profile and release on a filesystem
that supports hard links. Publication refuses to replace a prior set
unless every output already exists and is byte-identical. A crash can
leave an incomplete set; build into a fresh directory in that case.
Do not mix generated headers from different builds.

On Windows x64 the bundled Clang and LLD omit the link time from the DLL.
With the same source, toolchain and output filename, rebuilding in another
directory produces the same DLL, import library, header and contract sidecar.
An unchanged build can also reuse its original output path. If you set
`HUE_CC`, your compiler and linker control timestamp handling.

`hue lib pack` takes the same arguments as above. It requires all three
sidecars to agree and verifies their kind, target, header, table, native
payload and (when applicable) import-library digests. A marked header
without matching sidecars is an error. The resulting v2 archive binds
the table to all three native slices. `hue lib inspect FILE.huelib --json`
exposes `version`, `contracts`, the header, and generated bindings.
`hue lib extract` also emits the selected slice's sidecar. Uncontracted
legacy v1 archives have no table. A v2 library cannot be used as a linker-only manifest entry. Do not strip markers or repack raw native
files with a different interface.

To import a v2 library, review the entire native dependency, then use
`trusted = true` on that dependency. Hue checks each call against the
published requirements before using supported postconditions. It cannot
independently prove the binary implements the table. The result is
**CONDITIONAL**, including for static linking. Checksums and the lock file
detect changes; they do not authenticate publishers, prevent runtime
interposition, or replace ABI and implementation review. A changed
requirement can break a caller even if its ABI does not change. Regenerate
the lock only after reviewing the change. Conditional foreign calls do not get portable proof-cache hits.

The current contract subset is deliberately small:

- All exports in a contracted package must fit the supported named scalar
  C ABI and have verified empty effects. No trusted implementation,
  allocator dependency, raw pointers, non-scalar conversions or arbitrary
  foreign callbacks in this path.
- Predicates compare same-width, same-signedness integer arguments or a
  matching integer result with `<`, `<=`, `==`, `!=`, `>=` or `>`.
  Representable integer literals must also fit `i64`. An `ens` comparison
  describes `result` and can use an argument plus or minus a nonnegative
  literal. There are at most 256 clauses per symbol and 16,384 per table.
  A representable expression may still exceed what the verifier can prove.
  Local loop invariants, implementation `#assert` statements and private
  helper proofs are not caller contracts.
- Unsupported entry contracts fail the build instead of being copied as
  executable source or silently turned into an unchecked binding. For
  rich representations, publish a separate checked scalar interface,
  keep source dependencies, or use the appropriate explicit C boundary.
- Hosted native linking only. Do not use a v2 contract table to infer
  safe behavior for arbitrary `std::dylib` symbols or the [APE bridge](APE.md).

## 4. Use the linker only (v1)

Copy one package to `vendor/score.huelib`. In `hue.toml`:

```toml
name = "demo"
[dependencies]
score = { path = "vendor/score.huelib" }
```

Use the package's declared name as the dependency key. Normal OS filters and
transitive dependencies apply. Without `trusted = true` this supplies linker inputs, not a Hue
source module or an automatically trusted FFI declaration. In `main.hue`:

```hue
trusted ffi fn score(n: i32) -> i32
    effects: [];

fn main() -> i32 {
    if score(42) == 42 { 0 } else { 7 }
}
```

```text
hue lock
hue run --locked
```

The lock records the package path and a digest of the whole file. Changes
require reviewing and refreshing the lock. For a hosted build only the selected
target gets linked. Distribute the executable alone for this static example.
For dynamic builds also distribute the staged library beside it. If a different
library already occupies that path, build into a fresh output directory.
Freestanding builds cannot consume these hosted packages.

## Windows/Linux portable executable

`hue bundle` uses a different execution path from host linking. For a dynamic
package it can embed the enabled Windows DLL and Linux shared object in one
`.com`. Use the explicit trusted [bridge example](../examples/ape_huelib/README.md)
to open, resolve, call and close the selected payload. Omit `trusted` in this mode. The native declaration
above alone is not that bridge. The loader materializes the selected file in
temporary storage. On Linux, Cosmopolitan 4.0.2 can require native `cc` on
first load to prepare its loader helper; it does not rebuild the library.
No macOS execution is implied. Hosted static archives cannot be linked into
an APE. For static APE code use portable Hue or C source compiled by the
[portable build](APE.md).

For repeatable native fixtures and pack/extract comparisons, see
[`hue-lib-fixtures`](../tools/README.md). From Windows, with MinGW, WSL C tools,
and LLVM tools available:

```text
cargo run --manifest-path tools/Cargo.toml --bin hue-lib-fixtures -- target/score-fixtures --distro Ubuntu-24.04
```

Use a fresh output directory. Add `--hue PATH` to test package round trips
or `--windows-only` for a Windows C caller smoke test without WSL. With
`--from-fixtures DIR --hue PATH`, reuse known slices in a new output directory
without recompiling them. Inspecting or cross-linking Mach-O is not a macOS
execution test.
