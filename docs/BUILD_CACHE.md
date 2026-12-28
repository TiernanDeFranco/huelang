# Centralized build cache

Installed Hue automatically shares large parsed modules, verified proofs and supported native
objects across projects for `build`, `run`, `check`, `verify` and `ir`.
No shell setup is needed. The first eligible operation creates the cache.

| Host | Default directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Hue\cache` |
| macOS | `~/Library/Caches/Hue` |
| Linux | `$XDG_CACHE_HOME/hue` or `~/.cache/hue` |

Hue identifies an installation by its portable manifest or by
`std/src/lib.hue` beside the compiler or under its parent directory.
A [format 2 package](PORTABLE_WINDOWS.md#checking-an-upgrade) resolves
its bundled std under the content ID embedded in the compiler. The
compiler build fingerprint includes that ID, so rebuilding with a
different bundled library invalidates the previous proof identity.
The cache is
disposable and separate from those resources. Relative profile paths
are ignored. Without an absolute base directory or when running a
source-tree compiler without installed resources, package-local defaults
remain available.

Choose `--shared-cache DIR` to override the directory for one command,
or set `HUE_CACHE_DIR` for a shell. An explicitly empty environment value
disables automatic discovery. `--proof-cache FILE` selects a local proof
snapshot and bypasses automatic and environment selection. The two explicit
cache options are mutually exclusive. `--clean` bypasses shared syntax, pattern, typed body, proof and
native object reads and writes.

## Cached information

| Layer | Current reuse unit | Storage limit |
| --- | --- | --- |
| Syntax | One diagnostic-free parse of a 128 KiB through 1 MiB Hue source, including discovery hints, qualified paths, staging and capacity uses | 128 entries / 64 MiB, at most 8 MiB per encoded module |
| Pattern macros | Generated text and origins for at least 128 distinct sites per project | 128 snapshots / 64 MiB, up to 8 MiB per snapshot |
| Typed bodies | One module of eligible bodies before compile-time folding, checked individually against current dependencies | 128 modules / 64 MiB, up to 8 MiB per batch |
| Verification | Independently verified function, keyed by its typed operations, completed callee contracts, source-coordinate layout, checker build and verification settings | 16 MiB proof snapshot (or the requested `--proof-cache-budget`) |
| Cranelift | Complete native object for the checked, specialized runtime closure, keyed by compiler build, host target, source projection, lowering and optimization settings | 128 objects / 64 MiB |
| C (bundled Windows compiler) | Foreign or generated C translation unit, keyed by complete preprocessed input, compiler contents, target and profile | 64 objects / 32 MiB |

The proof snapshot retains different fingerprints, so switching between two
edits does not replace one with the other. An unchanged independent function
can be reused even if a different function changes. Source locations must
still match the resolved logical module/file ordering; unrelated project
graphs, changes to symbol numbering or synthetic sources may prevent reuse.
Conditional, unchecked, and rejected proofs are not persisted as independent
proofs. The checker still applies all current policies to restored facts.

For a closed std package, the shared proof snapshot can match functions
across applications with different numbers of modules and declarations.
The key uses the ordered std source contents and module names, the lowered
body, completed callee interfaces and the current compiler, target and
verification settings. Edits to a loaded std file invalidate the package
key. Every application still has to establish the requirements at its own
calls. A warm library and a rejected caller can appear in the same report.

Generated std sources, calls outside std and bound instances disable this
package mapping. Embedded code, indirect dispatch and unrecognized spans
fall back to the ordinary proof path. Nominal types still carry their full
layout identities and may miss after renumbering. Private `--proof-cache`
files retain their project-specific keys.

The Cranelift cache is checked only after current source analysis, verification,
specialization, and native planning succeed. It skips native object generation
on a hit, not those gates or linking. Generated C units and their foreign
dependencies can be reused independently. C preprocessing deliberately still
runs so edited headers, defines and source inputs cannot silently reuse an
old object. Small C inputs can be slower with caching because preprocessing
and toolchain fingerprinting also cost time.

The loader reads the source on every invocation. The syntax key includes
the exact bytes, compiler and bundled std identity, source index for spans,
entry role, source OS projection and C ABI. A source directive that changes
the projection forces a fresh parse. The loader rebuilds imports at the
current location. Macro expansion, name resolution, foreign header indexing,
type checking, verification and policy gates keep their own validity rules.
Even a rejected program can have valid syntax. A syntax hit says nothing
about whether a proof holds.

Small modules including the current std sources use the ordinary parser
because per-file disk I/O and decoding can outweigh the saved work.
For one-shot checks, the typed cache targets modules with at least 128
functions and 2,048 direct call or method expressions in top-level
initializers, expression statements and returns. This is a cost heuristic.
It can miss nested calls. Repeated sessions use the in-memory cache.
An edit to a module's expanded function syntax or signatures invalidates
its batch. On a hit Hue reconstructs summaries using current signatures
and checks each body's references against the current resolution results.
An imported type or call target can invalidate one body while neighbors
remain reusable. Changing only a callee's requirement can keep the caller
well typed while invalidating its proof. Policy checks still run.

Embedded C and compile-time blocks require fresh lowering, as do the
existing exclusions for proof calls, variant dispatch and staged
specializations. The in-memory std snapshot is separate from the shared
per-function proof cache. Generic specialization runs during
native planning. Cranelift presently caches complete objects, not individual
specialized machine-code functions. Changing its source projection conservatively
invalidates the whole object.

One-shot commands can reuse pattern macro output across relocated projects.
Edits to any loaded source invalidate the whole pattern snapshot. Hue
still compiles the declarations, resolves each invocation, enforces cycle
and size limits and parses the generated text. A valid expansion may
produce an invalid program. Compare diagnostic codes and expansion traces
with a clean run when investigating a failure.

## Inspect and reset

```text
hue cache stats DIR/proofs-v1.json --json
hue verify PROJECT --shared-cache DIR --cache-explain --timings --json
hue build PROJECT --shared-cache DIR --timings --json
hue cache prune DIR/proofs-v1.json
```

With `--timings --json`, inspect `persistent_parse_hits` separately from
in-process `parse_cache_hits`. Add `syntax_cache_ms` to `lex_ms` and
`parse_ms` for total syntax cost including cache reads and writes.
`persistent_expansion_hits` counts disk hits within `expansion_cache_hits`.
Charge snapshot I/O to `resolve_ms` and generated expression parsing to `parse_ms`.
The `persistent_type_hits` count is a subset of `type_cache_hits`.
`type_ms` includes typed cache I/O and dependency checks on successful runs.
Verification JSON reports `verification_cache.mode = "shared"` and the
persistent hit/miss counts. For independent one-shot invocations compare
`std_verify_hits` and `std_verify_misses` with the `persistent_hit` decisions
for the named std functions. `std_portable_hits` tracks in-memory session
reuse. Build JSON reports `native.cranelift_cache_hit`
and `native.c_cache_hits` (with a shared cache, the latter includes generated
C units). A Cranelift object hit reports zero lower/codegen time; the key
lookup, verification, and relink still take time.

The directory contains `proofs-v1.json`, `syntax-v1/`, `patterns-v1/`, `typed-v1/`, `cranelift-objects-v1/`, and
`c-objects/` for supported builds. Syntax and object caches evict older artifacts
automatically. Hue validates the proof snapshot under a short lock before
verification. If every candidate matches its complete fingerprint and
proof, and the snapshot fits the budget, a shared reader can finish
without taking the lock again. A concurrent prune stays effective. In
this case `stored` is zero and `retained` and `bytes_after` describe the
snapshot observed at open.

For edits and budget reductions Hue locks and rereads the latest snapshot
before atomic replacement. Proofs from the current run have first claim
on the byte budget. Older entries fill the space left over. Each candidate
must fit with its JSON key and separator. An oversized entry cannot crowd
out a smaller one. Numeric key order keeps the checksum deterministic.
Object publication also uses locks and same-volume staging for cache
directories on a different disk from the project. Busy, missing, or
corrupted shared entries cause fresh parsing, verification or code generation.
An unrecognized proof snapshot is left untouched; remove it manually only
after confirming it belongs to Hue, or select another cache directory.

For a repeatable Windows/Linux x64 measurement using independent relocated
project copies, run:

```text
python benchmarks/systems/shared_cache.py path/to/hue --pairs 5
python benchmarks/systems/syntax_cache.py path/to/hue --pairs 7
python benchmarks/systems/syntax_cache.py path/to/hue --calls --pairs 7
python benchmarks/systems/syntax_cache.py path/to/hue --patterns --pairs 11
python benchmarks/systems/std_cache.py path/to/hue --baseline path/to/previous/hue --pairs 11
python benchmarks/systems/proof_publication.py path/to/hue --baseline path/to/previous/hue --pairs 11
```

## Trust and target boundaries

Use a cache directory you control. Checksums detect corruption; they do not
authenticate an untrusted cache writer. Do not download syntax trees,
pattern expansions, typed bodies, shared proof snapshots
or object files from untrusted services. This is a machine-local cache, not an
authenticated distributed cache server. Build/compiler fingerprints and
native target identities prevent cross-platform binary reuse. macOS and Windows
do not yet share target-independent proof artifacts across compiler builds.
External/vendor, firmware and portable target native object caching is not
enabled in this implementation. Native object reuse is tested on Windows
x86-64; no macOS or Linux native execution is claimed here.
