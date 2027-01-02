# Centralized build cache

Installed Hue automatically shares compiled shader modules, large parsed modules, verified proofs and supported native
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
cache options are mutually exclusive. `--clean` bypasses shared shader, syntax, pattern, typed body, proof and
native object reads and writes.

## Configurable publication budget

Set `HUE_SHARED_CACHE_BUDGET_BYTES` to a nonnegative decimal byte count to proportionally scale the existing per-layer limits without expanding any default. For example, `65536` allocates at most 64 KiB of combined publication budgets. `hue cache inventory` shows the configured and effective per-layer limits; proof budgets remain decoded-size limits, while the stencil pack also conservatively accounts for uncompressed index/header bytes. `0` permits no new committed shared artifacts. Existing per-bucket locking and eviction rules are unchanged; the C bucket trims eligible old files on open, object buckets at publication, proofs and stencils at snapshot publication. This is a publication budget, not a synchronous global directory quota: preexisting artifacts, staging, lock and unrelated files can remain, and concurrent builds must use the same environment value to share its limits. Explicit private proof-cache files and project-local C caches keep their existing budgets. Invalid byte counts reject rather than silently using a larger cap.

## Cached information

| Layer | Current reuse unit | Storage limit |
| --- | --- | --- |
| Syntax | One diagnostic-free parse of a 128 KiB through 1 MiB Hue source, including discovery hints, qualified paths, staging and capacity uses | 128 entries / 64 MiB, at most 8 MiB per encoded module |
| Pattern macros | Generated text and origins for at least 128 distinct sites per project | 128 snapshots / 64 MiB, up to 8 MiB per snapshot |
| Typed bodies | One module of eligible bodies before compile-time folding, checked individually against current dependencies | 128 modules / 64 MiB, up to 8 MiB per batch |
| Verification | Independently verified function, keyed by its typed operations, completed callee contracts, source-coordinate layout, checker build and verification settings | 16 MiB proof snapshot (or the requested `--proof-cache-budget`) |
| Cranelift | Complete native object for the checked, specialized runtime closure, keyed by compiler build, host target, source projection, lowering and optimization settings | 128 objects / 64 MiB |
| Shader modules | Validated generated Hue from the exact composed shader graph, compiler, GPU backend and SDK identity | 128 artifacts / 16 MiB |
| Cranelift function stencils | Independently compiled machine-code stencil on a whole-object miss, keyed by Cranelift's version, exact CLIF stencil and target ISA/flags; current symbol and source parameters reapplied | 32 MiB payload, 32,768 entries, up to 2 MiB per stencil (plus bounded index/header) |
| C (bundled Windows; stock Apple Silicon hosted Clang for larger C workloads) | Eligible foreign or generated C translation unit, keyed by complete preprocessed input, compiler contents, target and profile | 512 shared objects / 32 MiB |

The proof snapshot retains different fingerprints, so switching between two
edits does not replace one with the other. An unchanged independent function
can be reused even if a different function changes. Source locations must
still match the resolved logical module/file ordering; unrelated project
graphs, changes to symbol numbering or synthetic sources may prevent reuse.
Conditional, unchecked, and rejected proofs are not persisted as independent
proofs. The checker still applies all current policies to restored facts.

The automatic shared-cache policy re-verifies a narrowly bounded class of tiny
constant scalar leaf bodies instead of persisting them. They have no inputs,
calls, contracts, mutable storage, branches, loops, references, heap, foreign
or staged operations, and only small straight-line scalar expressions.
This is a cache admission decision, not a proof shortcut: the ordinary
verifier runs on each one-shot invocation. If all relevant bodies qualify,
the proof snapshot is not opened or modified. In mixed projects, other
eligible proofs retain normal lookup and publication. Cache reports include
`skipped_cheap` and, when no snapshot was opened, `bypassed_cheap`.
Explicit `--shared-cache`, `--proof-cache`, `--proof-cache-budget`,
`--cache-explain`, and in-process repeated checks keep the existing cache
policy. Existing snapshots are not deleted by this admission decision.


For ordinary closed leaf functions in a shared cache, in modules with at least
128 resolved functions, a length-changing edit
before the function can no longer invalidate its otherwise identical proof
merely by shifting source byte coordinates. Smaller modules keep the ordinary
key because their limited edit invalidation does not justify the warm-build
overhead. Hue fingerprints a framed typed-IR
projection, keeping all types, operations, control flow, contracts, module and
function identities, and verifier settings; only coordinates wholly inside
the original declaration/body range are expressed relative to its start.
Restored proof locations are rebased and checked against the current source.
The optimization excludes inferred requirements, calls, foreign/embedded
code, staging, trait contracts, mutable statics and unrecognized expression
or coordinate shapes. Any unsupported case retains the exact original key.
Proofs that contain locations outside that function also keep the exact
absolute key. No new proof kind is accepted, and this does not change private
project-specific cache semantics.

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
dependencies can be reused independently. In the default mode, C preprocessing
deliberately still runs so edited headers, defines and source inputs cannot
silently reuse an old object. The explicitly enabled Windows hermetic mode
below can skip that preprocessing only after validating a closed input snapshot.
Small C inputs can be slower with caching because preprocessing
and toolchain fingerprinting also cost time. The bundled tool fingerprint now
hashes all `.exe`, `.dll` and `.cfg` contents independently, then hashes sorted
names, lengths and full digests in canonical order. On a large toolset, if the
requested build job budget permits, one worker hashes the largest file while
the caller hashes the remaining files. `--jobs 1` and tiny toolsets are
serial. Both modes produce the same key; no timestamp-only reuse is allowed.
The v6 C-object cache key cannot reuse older fingerprints.

## Optional closed C preprocessing cache (Windows)

For hosted builds using Hue's bundled Windows C toolchain and shared cache,
`hue build … --c-hermetic-cache` enables a conservative fast lookup for
foreign C translation units. Alternatively opt the project into this mode:

```toml
[build]
c_hermetic_cache = true
c_hermetic_roots = ["third_party/vendor_a", "third_party/vendor_b"]
```

Declare additional existing input directories with repeated
`--c-hermetic-root DIR` or `c_hermetic_roots`. Manifest-relative roots resolve
relative to the manifest, not the caller's directory. These declarations
extend the closed input namespace, **not** Clang's include search order.
Use the existing C include flags for include search. Roots must be explicit
nonescaping directories; the root options require hermetic mode. Do not
include generated build outputs or large unrelated directories.

Hue captures the complete admitted namespace, including exact file names,
contents and modification timestamps (for C's `__TIMESTAMP__`), plus compiler
and command identity. It keeps actual Windows read handles open through
C preprocessing/code generation to reject concurrent writes, replacement and
redirected paths. Membership is checked again after capture. The actual
compiler's redirect-only virtual filesystem excludes undeclared files, so
an otherwise valid source may need another declared root. Direct inclusion
of the current build's reserved output/workspace is rejected; optional include
queries cannot observe those reserved files. Bounds, unsupported paths,
volatile preprocessor date/time macros and unavailable locks can reject the
build. The locks are released before output publication. Ordinary mode remains
available for projects that need unrestricted input discovery.

A matching snapshot and exact compiler/flags can use a reference to an existing
validated object rather than spawn a C preprocessing process. A change to any
captured file or directory membership invalidates this conservative fast key.
Unrecognized inline assembler is not eligible for this fast reference or the
object cache: it still runs sealed C preprocessing and compiles the result
uncached, preserving external assembler inputs. The existing verifier and
linker always run. `--clean` is incompatible with hermetic caching; it bypasses
shared cache reads/writes as above. The closed-mode references are bounded and reuse the
existing object budget; no duplicate source snapshots are retained.

This is opt-in because capture itself costs time. In matched actual Windows
PerroC engine+CLI development builds (299 foreign units), ordinary warm C
builds took about 7.6 seconds total and hermetic warm builds about 2.9–3.1
seconds. Cold development builds took about 14 seconds ordinary versus 23–25
seconds hermetic. Executed outputs and archive member data matched; Windows
PE comparisons normalize only actual linker timestamp fields. A changed file
may also cost more than ordinary caching because the full closed namespace is
conservatively invalidated. These are workload measurements, not a universal
speedup. `--timings --json` reports `hermetic_preprocess_hits`,
`hermetic_asm_fallbacks`, and the cache-identity and C-worker timings.

On Apple Silicon, hosted C builds use the shared object cache only when
eligible C source files and the generated header total at least 256 KiB.
This conservative workload gate avoids hashing the large Clang executable
for tiny builds; source size is a heuristic, not a guaranteed speedup.
When this same C workload gate is met, stock non-ARC Objective-C `.m`
units may also be cached under a separate language identity. Other
non-C translation units always compile directly. Small or Objective-C-only
builds retain the existing direct path; this does not widen the Apple
workload gate. External targets and firmware keep their existing separate
paths.

Only the stock `/usr/bin/cc` route is eligible. Hue checks the actual PATH
selection, selected Xcode, complete resolved Clang executable contents,
canonical SDK and SDK metadata, resource directory, OS build and exact
effective preprocessing/codegen profile flags. It checks that pinning the
selected developer directory preserves the stock effective cc1 commands;
it does not override SDKROOT. Explicit compiler/SDK/deployment/include
environment overrides, custom configurations, modules/plugins and
unrecognized tools or targets bypass the native cache. The complete
preprocessed input still determines each unit's object key.
Within a build, file identity and SDK/resource symlink checks also reject
a concurrent toolchain change before cached objects are used or published;
these checks are not a timestamp-only cross-build cache key.
The Windows and existing Apple C key formats are unchanged. For an eligible
Objective-C unit, additional effective cc1 probes must match the pinned
stock toolchain and identify the native macOS Objective-C runtime and
non-ARC `objective-c` / `objective-c-cpp-output` inputs. Objective-C
preprocesses to its own `.mi` scratch file and compiles in the preprocessed
Objective-C language, not C. The separate Objective-C key incorporates
that language's effective flags plus the full C compiler identity. A failed
Objective-C probe keeps the unit direct without discarding ordinary C
cache eligibility. No modules, ARC, Objective-C++, custom toolchains or
other SDKs are newly enabled. Cache checksums detect corruption, not malicious writers.
See `tests/macos_native_c_cache.rs` for the actual stock native C test,
including header/macro/profile changes, corrupted cache repair, executable
instruction comparison, cross-project reuse, and deliberate toolchain
override bypasses.

On the tested M1 with Apple Clang 21 and an optimized Hue executable,
the unmodified compression example (2,026,857 emitted/header/C-source
bytes, one generated and three foreign C units, jobs=2, release profile)
had three matched uncached build wall times of 3.374, 3.477 and 3.481 seconds
and warm times of 0.522, 0.522 and 0.523 seconds: median 3.477 to 0.522 seconds
(6.66x, including current analysis and linking). Each run had identical
ARM64 instruction bytes and correct exit behavior. The cold seed took
4.005 seconds; no cold-build speedup is claimed. An independent project
reused all four eligible objects. Tiny 454-byte emitted-C fixtures
bypass native caching and took around 0.10 seconds.

The separate Objective-C extension retains all five pre-existing C cache
keys in the offscreen Metal compute example, adding four distinct
Objective-C keys. On the same M1, with two jobs and release mode,
three alternating warm builds against the previous C-only optimized
compiler measured 1.94, 1.97 and 1.90 seconds versus 1.67, 1.64 and
1.62 seconds (median 1.94 to 1.64 seconds, 15.5% less total wall time).
The native C/Objective-C phase median fell from 1.438 to 1.111 seconds.
Each pair had identical ARM64 instruction bytes and passed the actual GPU
compute/indexed readback checks. Direct stock C compiler objects and
preprocessed Objective-C objects for all four renderer/Cocoa source files
were byte-identical at both -O0 and -O2. These measured fixtures do not
imply a general compiler speedup; cold misses still require compilation.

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
native planning. Changing the source projection conservatively invalidates the
complete Cranelift object. On that miss the compiler lowers the current verified
functions and uses Cranelift's own incremental compilation key and serialized
stencil facility to reuse unchanged machine-code bodies. Current external symbol
references and relocation parameters are reapplied. A whole-object hit still
bypasses lowering and the stencil cache entirely.

The function stencil pack is a trusted local compiler artifact, versioned with
the compiler build and checksummed before decode. It is read once per object
miss; new entries are merged and atomically published under a bounded lock.
In-process workers share the pack and older entries are evicted on publication.
Corruption causes recompilation, never skipped verification. Clean builds do
not read or publish stencils.

One-shot commands can reuse pattern macro output across relocated projects.
Edits to any loaded source invalidate the whole pattern snapshot. Hue
still compiles the declarations, resolves each invocation, enforces cycle
and size limits and parses the generated text. A valid expansion may
produce an invalid program. Compare diagnostic codes and expansion traces
with a clean run when investigating a failure.

## Inspect and reset

```text
hue cache inventory [DIR] --json
hue cache audit [DIR] --json
hue cache stats DIR --json
hue cache stats DIR/proofs-v1.json --json
hue verify PROJECT --shared-cache DIR --cache-explain --timings --json
hue build PROJECT --shared-cache DIR --timings --json
hue cache prune DIR/proofs-v1.json
```

`hue cache inventory` uses `HUE_CACHE_DIR` or the installed per-user cache location when DIR is omitted. It reports metadata-only stored file bytes and artifact counts by layer, along with staging and lock bytes, ignored regular-file bytes, skipped redirects, and each layer's default budget and basis. Stored bytes reflect application-level compression (file length, not filesystem block allocation). The report does not decode or authenticate artifact payloads, take a cache lock, create missing directories, recurse into unknown directories, or delete anything. It is an observational inventory, not a consistent transaction during publication. `hue cache stats DIR` is an alias when DIR already exists; proof-file stats and pruning remain unchanged.

`hue cache audit [DIR]` performs a deeper read-only scan of committed artifact files. For keyed blobs it recomputes the cache-key checksum, bounded-decodes any compressed payload and reports decoded payload bytes. It uses the existing proof and Cranelift stencil snapshot readers to report valid, stale-build and invalid artifacts. It identifies up to 128 affected filenames per layer, and exits nonzero for invalid/unavailable artifacts, redirected paths or malformed cache bucket kinds. A vanished entry may reflect concurrent publication and is reported separately. Audit checks local artifact integrity, not whether an artifact matches the current source or can be reused. It never deletes or repairs a file; the ordinary build path handles cache misses and safe replacement under its existing locks.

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
lookup, verification, and relink still take time. On object misses,
`native.cranelift_function_cache_hits/misses` count successful upstream stencil
restores and fresh machine-code compilations; `native.cranelift_function_cache_read_ms`
and `native.cranelift_function_cache_publish_ms` measure pack I/O. `native.cranelift_codegen_workers`
reports the peak native compile worker count (0 for a whole-object hit).

The directory contains `proofs-v1.json`, `syntax-v1/`, `patterns-v1/`, `typed-v1/`, `cranelift-objects-v1/`,
`cranelift-stencils-v1/`, and `c-objects/` for supported builds. Syntax and object caches evict older artifacts
automatically. Hue validates the proof snapshot under a short lock before
verification. If every candidate matches its complete fingerprint and
proof, and the snapshot fits the budget, a shared reader can finish
without taking the lock again. The v3 proof snapshot checks the checksum
against the exact encoded entries payload before decoding the map; older
v1/v2 snapshots are checked by their original normalized checksum and
reverified/migrated. A restored entry that still passes the current trust and
eligibility gates retains its already-validated encoding instead of building
a second copy. If publication is needed, current reused entries retain their
previous priority in the bounded merge. A concurrent prune stays effective.
In this case `stored` is zero, `reused_without_reencode` reports avoided duplicate encodings,
and `retained` and `bytes_after` describe the
snapshot observed at open.

For edits and budget reductions Hue locks and rereads the latest snapshot
before atomic replacement. Proofs from the current run have first claim
on the byte budget. Older entries fill the space left over. Each candidate
must fit with its JSON key and separator. An oversized entry cannot crowd
out a smaller one. Numeric key order keeps the checksum deterministic.
Object publication uses exclusive bucket locks and same-volume staging,
including for caches on a different disk from the project. Readers use shared
locks, so independent readers do not force each other into fresh compilation.
Corruption is a miss, not a write by a shared reader. An exclusive publisher
rechecks an existing entry and replaces it only if invalid; corrupt objects
outside the size limit are not copied. C object publication hashes and copies
the payload once, fills its checksum, syncs and renames atomically.

New staging files use the reserved `.hue-cache-stage-v2.<key>.<pid>.<nonce>.tmp`
name inside the owned cache bucket. Publication holds the bucket lock until
rename. On the next exclusive maintenance/publication scan, abandoned regular
staging files with the exact reserved name are reclaimed; old/unrecognized
names, directories and redirected paths are left alone. Thus an interrupted
publisher cannot accumulate new abandoned files across successful scans.
Busy, missing, or corrupted shared entries cause fresh parsing, verification
or code generation.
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
External target profiles, firmware and portable target native object caching
are not enabled in this implementation. Native object reuse is tested on
Windows x86-64 and the stock Apple Silicon C SDK; no Linux native execution
or Apple Cranelift support is claimed here.

## Adaptive disk compression

Shared cache payloads use an adaptive LZ4 block envelope when the encoded bytes
including the header are at least 12.5% smaller and the original payload is
at least 4 KiB. Small or incompressible artifacts stay in their existing raw
format. Artifact identity still comes from the full checked input, compiler,
target, settings and dependency key, not the storage codec. The envelope has
a version marker, original decoded length and BLAKE3 digest. The reader rejects
oversized, truncated, malformed or digest-mismatched payloads before the
consumer can use them. Existing raw artifacts remain readable when their
compiler/input keys still match. C object cache keys advance from v7 to v8
so older Hue installations cannot mistake a compressed payload for a native
object. On a cache miss, the existing toolchain rebuilds the object.

The proof snapshot's existing entry checksum and exact writer-merge rules apply
after decoding; its exact physical snapshot digest identifies the reader's
validated version. `bytes` in inventory and `bytes_before/after` in proof
statistics measure stored disk bytes. `decoded_bytes` and
`decoded_bytes_before/after` measure logical size. The proof budget and
stencil payload/entry budgets retain their logical uncompressed constraints,
so compression cannot make one decompression unbounded. Blob cache eviction
uses its stored byte and count budgets plus the existing per-artifact
decoded-size bound. Explicit local `--proof-cache` files remain JSON-readable.

The cache is not a trust channel. Verification, target checks and current
dependency fingerprints still gate every reused payload. A parallel build
uses its own current source/ABI closure and private link inputs; shared
publication is locked and atomic and cannot change another build's verified
artifact identity. Do not overwrite raw link objects with compressed bytes.

The Windows Cranelift matched gate used three alternating baseline/candidate
pairs per size, verified each build without trust or unchecked operations,
ran all resulting programs and compared final PE `.text` section bytes.
Sizes below are median stored file bytes measured by the benchmark;
wall times are medians, not a universal performance claim.

| Functions | Cold bytes before / after | Edited bytes before / after | Warm wall ms before / after | Edited wall ms before / after |
| --- | ---: | ---: | ---: | ---: |
| 1,089 | 1,072,053 / 234,208 | 1,260,681 / 263,872 | 155.46 / 142.37 | 195.95 / 187.44 |
| 4,353 | 4,339,514 / 958,365 | 5,094,711 / 1,088,279 | 337.64 / 330.32 | 479.80 / 477.86 |

All 24 final executable text sections agreed within the matched workload
size; compression changes only cache storage, not generated code. The two
cold median times were 232.20 / 229.91 ms and 581.38 / 582.31 ms. The native
C cache uses the same adaptive envelope with bounded restore and writes raw
validated objects to the private build directory, not to a shared link path.

Final Windows regression evidence: 397 first-gate tests passed; 51 final gate
checks including driver C-cache corruption and native staging tests passed.
Both opt-in native regressions passed: six pairs of concurrent independent
worktree builds (three each C and Cranelift, distinct executable results),
and generated C object reuse/invalidation across projects. A real vendor C
translation unit with a 32 KiB static data fixture compressed from 33,680
stored bytes to 805 bytes (including the outer checksum). The old compiler and
new compiler both rebuilt and ran the test application while sharing one
cache; both retained three same-worktree warm C hits. The relocated C build
had one hit: location-sensitive preprocessing may still conservatively miss.
These are fixture measurements, not a claim about all objects or C build
speed. No native Linux/macOS compression benchmark was run.

### Apple direct preprocessing

Stock Apple Silicon large hosted C object-cache builds automatically use
direct preprocessing when qualified. Set `HUE_APPLE_DIRECT_PREPROCESS=0`
to disable this path or `1` to request the same qualified path explicitly.
Other explicit values disable the path. Hue still preprocesses every
translation unit and hashes its complete bytes, and uses the ordinary stock
compiler for code generation and linking. The direct Xcode driver is only
used when the effective xcrun environment, exact command-class traces,
selected tool identity and admitted actual argument grammar agree. Unknown
flags, custom compilers, non-baseline targets or unrecognized environment
changes keep the ordinary stock route. This does not add a cache or change
cache keys. `--timings --json` reports actual direct invocations as
`apple_direct_preprocess_invocations`. Other targets are unaffected.
