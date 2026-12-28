# Frontend architecture

```text
UTF-8 files -> lex -> parse -> module discovery + name resolution
         -> macro expansion -> trait binding and type checking -> typed CFGs
         -> staged evaluation -> callee-first Memory Checker
         -> verification reports -> text or JSON
```

## Modules

| Rust module | Responsibility |
|---|---|
| `diag` | Indexed source files, byte spans, source excerpts and structured diagnostics |
| `syntax` | Byte-oriented tokenization, recursive syntax parsing, precedence and recovery |
| `macros` | Bounded declarative matching, template emission and token origin tracking |
| `resolve` | Module discovery, parse cache, namespaces, root configuration and call resolution |
| `traits` | Concrete implementation matching, signature substitution and trait contract inheritance |
| `ir` | Indexed locals, functions and blocks, typed expressions and explicit control flow |
| `sema` | Type and mutability checks, lexical scopes, signatures and lowering to typed IR |
| `verify` | Independent verification of typed functions and contract obligations |
| `session` | Check orchestration, settings, timings and report reuse |
| `driver/package` | Deterministic local dependency graphs and lockfile checks for CLI projects |
| `layout`, `ffi` | Concrete native representations and target C signature and layout checks |
| `native`, `driver/build` | Verified C11 or Cranelift lowering, C compilation and host linking |

Tokens store a compact kind and a span into the source. The lexer scans source ranges. The AST owns names, decoded literals and nested syntax. `req`, `ens`, `inv`, `#assert` and bracketed proof directives lower to proof obligations. Staged expressions and blocks lower to concrete evaluation sites. The IR holds typed expressions in indexed CFG blocks with explicit instructions for local creation, stores, early destruction and scope end. Allocation, calls, pointer creation and dereference remain visible in typed expression nodes. Scope and return cleanup follow reverse declaration order.

Module discovery opens each selected file once and identifies it through that handle. Windows uses a volume and file ID, Unix uses device and inode, and other cases use a canonical-path fallback. Source reads still compare exact contents for parse reuse. Retained source text is shared among current checks, parser entries and std snapshots where content matches. Source line tables are built on demand when rendering locations. A deterministic namespace map resolves imports before function bodies. The dependency graph records filesystem containment, explicit imports and resolved qualified references. Module cycles are checked on import edges. Qualified call targets use indexed function IDs, which let the verifier use typed signatures without repeating path resolution. A project that names `std` loads the source standard-library package as an isolated root. The resolver discovers its APIs, traits and design declarations in source, with target capability rules applied at import boundaries. The target and default provider come from root configuration. Typed blocks record resolved module or lexical provider overrides. Native planning specializes direct allocation-capable calls by the effective provider. The verifier checks whether operations are reachable and whether the selected provider supports them.

A package input supplies an entry file, source root and direct dependency namespaces. The resolver indexes relevant directories in deterministic path order and loads referenced source files before sorting verification work. It resolves visibility from the declaration's module and package identity. Re-exports reuse the same declaration IDs. The portable std cache tracks actual std source files and stays isolated from user packages.

The coherence pass registers each source declaration once. Multiple imports, aliases and re-exports reuse the loaded declarations. The supported concrete type shapes compare by normalized identity. Conflicts group all distinct origins for an application and order them by resolved module and source location. Resolution rebuilds the implementation table before typed-body or proof-cache reuse. Cached typed bodies recheck call targets, visibility, layouts, constants, variants and selected implementations. Cached proofs depend on the current typed body and the verified interfaces and summaries of its callees.

Concrete record layouts resolve before function lowering. The frontend computes native field offsets once and fingerprints the immutable record definition, including fields, visibility and layout. Typed IR hashes the fingerprint at each use. It still compares full definitions for structural equality. A changed constructor resolution, layout, field type or visibility invalidates relevant typed bodies. Field accesses carry indexed projections in the typed IR and use the ordinary storage checks. Matches lower to branches for the two supported tags and explicit lexical cleanup for the subject and arm bindings. The Memory Checker tracks the same shape, provenance and effects throughout.

## Trait methods and compile-time work

Concrete trait implementations resolve their trait, substitute the supported type arguments and receiver type, match methods and inherit omitted contracts. A concrete implementation can refine contracts by structural matching, conjunction implication and checked integer intervals. Caller-facing requirements stay inherited. The method proves inherited and additional guarantees. General implication and declared interface effect refinement have separate design requirements. Each accepted implementation body enters the ordinary function pipeline. A statically resolved trait call uses the selected method's typed contract and verification summary. Every reached memory operation and proof clause in the method must pass verification.

For scoped implementations, resolution registers canonical traits, receiver types, arguments and providers. It records module imports and explicit `use impl` choices separately. Type checking resolves an implementation before emitting a direct call. A one-parameter generic instance carries a selected implementation and forwards it for the same nested bound. Provider identity separates otherwise identical instances in typed IR and proof dependencies.

Generic bodies first verify against the called traits' declared interface. The checker uses conservative write effects and the inherited guarantees. Concrete verification can publish stronger results after the interface check succeeds. Typed-body reuse rechecks bound calls, method witnesses and scope choices against the current tables. The proof cache includes the selected callee, its declared interface and its verified summary. Independently checked source packages keep their own scope choices. A future package artifact must preserve those resolved identities and interface fingerprints.

## Expansion and staged evaluation

Module discovery registers macros next to ordinary declarations. Imports resolve before expansion. Staged named invocations resolve to pattern macros, procedural declarations or ordinary calls. The pattern engine matches typed syntax fragments against compiled token-tree patterns. It renders structured output tokens into a virtual source for the existing parser and keeps a token-to-source map. It bounds ambiguity search, output size, nesting and expansion cycles. The session caches compiled definitions and matched expansions. Ordinary name and type resolution still sees the expanded body, so changes to a generated call's target retain normal dependency tracking.

The evaluator runs after typing, before verification of ordinary runtime control flow. It executes exact scalar and optional states using the verifier's operations and contract checks and folds staged expressions to typed constants. It records reached function bodies as dependencies of successful sites. The session reuses results only while the typed expression and those callee bodies match. Generated code undergoes the same verification rules, including compile-time failures on unproven operations. `hue expand` exposes virtual text, invocation and definition spans, and token origins.

Record attributes have an earlier declaration pass. It resolves existing imports and record layouts, then evaluates the supported attribute subset over frozen field metadata. Each output becomes one ordinary function, with source origins in the virtual file. Final imports resolve generated names before body expansion and verification. The same record metadata serves staged scalar queries and CLI tooling. General procedural execution and reflection over verified contracts remain future work. See the [metaprogramming specification](METAPROGRAMMING.md).

Root asset declarations load bounded, project-relative byte snapshots before expansion. Staged byte and length queries become ordinary literals before typed-body fingerprinting. Compiler JSON exposes the asset digest for build tooling. Unchanged observed values can keep existing proofs.

## Native trust instrumentation

The [shared native plan](../crates/huec/src/native/plan.rs) accepts a
restricted tree of comparisons for an instrumented foreign call. Capture
inputs by source parameter position before the C ABI flattens slice
arguments. The C emitter saves input scalars and view descriptors.
Cranelift uses the evaluated SSA values. Each backend checks the result
before use. Leaves are total, side-effect-free comparisons, so evaluating
both sides in Cranelift cannot trigger an extra load or call. Reject an
unsupported leaf even inside a disjunction. Keep this representation
separate from executable Hue expressions and proof summaries.

In ordinary Hue expressions `&&` and `||` retain short-circuit effects.
The C emitter walks a left-associated chain iteratively and emits the
right side inside each guard. This bounds compiler stack use for long
chains without changing which calls execute.

## Verifier

[Slice copies](CONTRACTS.md#slice-element-snapshots) use the ordinary
typed index evaluator at entry after requirements. The checker retains
immutable entry samples alongside invalidatable current samples. A key
includes the backing root, the child and array field identities for
[paired storage](RECORD_INVARIANTS.md#paired-columns), and an exact or
symbolic index after applying the view offset. Equal numeric indices do
not merge columns. Both tables participate in root compaction. A Copy
token records an observed generic value independently of the storage's
current instance. It never establishes inequality or access permission.

[`verify/lookup.rs`](../crates/huec/src/verify/lookup.rs) recognizes
[guarded cell equalities](CONTRACTS.md#successful-lookups) in checked
read-only calls. A pending sample shares the result payload's snapshot
and captures the input view's extent. Only the matching present branch
activates it. Pending cells cannot answer a read, become entry samples
or survive via preservation of a different coordinate. Alias invalidation
and root compaction use the same tables as ordinary cell observations.
Direct indexed comparisons consume the operands already checked during
evaluation. Accessing one field of a flat integer record still checks
that field's permission and records its read footprint.

[`verify/option_writes.rs`](../crates/huec/src/verify/option_writes.rs)
tracks parameter writes before footprint deduplication. Follow both
successors from each writing block. A reachable possible absence, unknown
footprint or summarized loop prevents publishing `only_on_some`. This bit
participates in caller cache identity. For an independently verified call
with one tracked writable inline record, guard prior element observations
with the returned option's identity in the usual 64-entry read table.
Compaction discards guards with dead identities. Retain up to 32 additional
relations between visible caller symbols per outcome of a writable call.
These limits can lose proofs. They cannot grant access to a cell.

For [guarded integer equalities](CONTRACTS.md#guarded-integer-postconditions),
`needs_arithmetic_terms` checks both sides of conjunctions and disjunctions
for the existing arithmetic equality pattern. It requests the same bounded
value-identity tracking as a top-level equality. It never evaluates a guard
or publishes a fact by itself. Representability, short-circuiting and
ordinary snapshot invalidation still apply.

For [optional arithmetic](CONTRACTS.md#exact-arithmetic-in-a-present-option),
`result_term` recognizes a direct equality guarded by absence of the
same option on the existing pure Hue call path. Preserve the evaluated
operands in `PresentPayload.present_key`. Compaction remaps operand
identities with the ordinary term rules and discards a key if an operand
is gone. A present branch or an immediately known Some imports the
equation. A constant offset also permits intersecting the original
operand range with the inverse image of the payload range, using checked
subtraction. Neither compaction nor an absent branch activates the key.

For [boolean updates](CONTRACTS.md#preserving-a-live-row-across-insertion)
of nested prefixes, collect unconditional write limits for the first
writable record. The backing index of **every** array store must equal
a field of an immutable flat integer argument or the stored entry length
of the target column. The latter uses an existing `old` snapshot, so a
later increment cannot shift the inferred limit. Direct stores are
eligible here. Neither a current element read after mutation nor a
boolean result can certify a write-free path. Validate the column and
length pair against its initialized prefix on cache import. Do not
forward optional copies or match rules through this case.

For [occupied insertions](CONTRACTS.md#rejecting-an-occupied-insertion),
`write_footprint.required_vacancy` stores the selector, key field and
dense column common to every first write. Infer it only from an active
entry read and the two checked length comparisons. Inspect the first
write before skipping scalar metadata. An unrecognized first write,
a different required lookup or a possible true return without a
parameter write disables the rule. Include it in caller cache identity
independently of indexed write limits. Refuting the rule keeps the
entry observations and refines the boolean to false after ordinary
permission checks. No additional load is generated.

For [stationary observers](CONTRACTS.md#observing-a-stationary-key-after-success),
`WriteFootprint.indexed` lists necessary conditions on the entry state
for writes to nested columns of the first mutable record argument.
Collect the complete set of projected writes of the first delegated
update on each path **before** havoc. Scalar metadata still takes the
normal write path. Describe the index itself, or a sampled integer or
integer field at that same index in another column, by equality to an
immutable argument field or the checked predecessor of a prefix length.
Merge all possible write cases across paths. If any array effect lacks
such evidence, discard the refinement. Direct stores, alias translation,
a second writing call on one path or exceeding 64 cases also disable it.

Callers use only evaluated arguments and active entry samples of the same
backing. Keep an observed cell across the ordinary call effects only if
each possible case for that column is contradicted at its coordinate.
No conclusion follows from a different symbol alone. Cache comparison
includes the indexed effects even when the coarser field paths match.

[`option_writes/forwarding.rs`](../crates/huec/src/verify/option_writes/forwarding.rs)
handles [relocation](CONTRACTS.md#observing-a-moving-tail) separately.
For a writable record and immutable integer key record, find a checked
entry cell at a key field whose value equals the delegated helper's
index. Recognize guarded copies from a column's own old tail and guarded
inverse repairs through an old tail field. Intersect the helper clauses
across possible updates. Any potentially present return without a
parameter write disables forwarding, even if all refusals are write-free.
The summary stores field paths in `write_footprint.forwarded`. Changes
invalidate callers independently of the set of written fields.

For [definite refusal](CONTRACTS.md#proving-refusal-before-testing-the-result),
intersect `write_footprint.required_match` separately from copies. At each
eligible delegation prove both live bounds and full integer-record equality
at the exact selected row before any parameter write. Validate the field
paths against the two prefix layouts on import. A change to this rule
invalidates callers even if all write and copy summaries stay identical.

At a verified call with one writable root and no raw access, use current
lengths and active reads to refute a necessary condition. Require a
write-free absent outcome. Retain permission and write-limit checks,
preserve the original state and import exit clauses with a known absent
result. No speculative reads or additional runtime guards are emitted.

Capture only active caller samples. Check each guard against its own
exit length using the present outcome's bounds. A pending copy and a
refusal sample can share an option identity but activate on opposite
branches. Both use ordinary write invalidation and compaction. A missing
source, unproved guard or exhausted read budget drops the corresponding
fact. No re-evaluation of arguments or extra memory access is needed.

[Mutable integer slice updates](CONTRACTS.md#advancing-a-stored-generation)
can prove a return tag without a write-free refusal summary. At the
checked entry snapshot, compare a necessary old element with an
evaluated argument. A contradiction rules out presence. Always process
the footprint and invalidate affected observations. Afterward, publish
a stored payload through the existing lookup guard or defer a matching
entry sample on absence through the option write machinery. Each
requires its own explicit checked equality. The absolute coordinate
must refer to caller storage. The saved cell never grants read access.
No new persistent summary format is needed because the current callee
contracts and footprint already participate in the proof key.

For [key removal](CONTRACTS.md#preserving-a-key-across-removal), unequal
current values in one nested column imply different coordinates.
Compare flat integer keys when a successful lookup activates its sample.
Before checking call requirements or applying write limits also compare
observed integers. Separation does not depend on callee guarantees.
Exclude pending lookups, old values, opaque tokens and other columns.
When a present lookup separates two coordinates, check whether both
already equal a common integer witness. Require non-strict bounds in
both directions for each equality. A contradiction eliminates only that
present branch. The absent branch must still verify independently.
Prefer the exact observation when a branch establishes that two
previously sampled coordinates coincide. An inverse-indexed `CopiedFrom`
destination is checked in the callee at exit. Skip it during transfer
because its entry coordinate could name a different row.

Install [slice write limits](../crates/huec/src/verify/slice_writes.rs)
after entry requirements and checked element and parameter snapshots.
Check each reached write against the evaluated backing coordinate,
including writes forwarded through calls. A limit can retain a literal
or parameter identity directly. For an inline append or a projected
[entry key](CONTRACTS.md#entry-fields-as-slot-indices), keep the length
path or typed observation and resolve it against the compacted snapshots.
For a guarded integer inequality in a requirement the checker can split
once at entry. It retains both alternatives, including the path where
the positions might coincide. An equality with a checked entry length
plus or minus a constant can preserve up to eight incident order facts
on the new length before compaction. Losing a fact reduces precision.
At a verified call, capture visible source values and instantiate limits
from evaluated arguments before invalidating the inferred writes.
Keep exact projections. Narrow broad slice effects only when the complete
set of allowed cells can be mapped. Retain samples proven disjoint from
each affected cell. Match the array field before the element coordinate.
The entry and exit lengths may differ. Reapply a guarded `CopiedFrom`
only after the exit bound is established for the captured input index.
Keep result slots and proof-local symbols out of entry bindings.
When a checked equality relates a new value to an entry snapshot plus
or minus a positive literal, keep the direct order of the two visible
values. The intermediate arithmetic identity belongs to the call and
cannot be exported. Reuse the ordinary bounded order graph for callers.
Intersect ranges along direct reciprocal non-strict order edges, considering
up to eight outgoing candidates. Retain up to sixteen distinct pairs of
evaluated integer symbols per path. Drop a pair when either symbol is
lost during compaction. Losing a fact only reduces proof precision.
Direct reciprocal bounds allow substitution in a distinct pair.
For a checked integer subtraction, `i < n` implies `i <= n - 1`.
Strengthen the latter to strict only with separate evidence of inequality.
Follow [the transfer implementation](../crates/huec/src/verify/element_copies.rs)
and [mutation tests](../tests/copy_snapshots.rs) when extending the model.
Generic inference checks nominal Copy eligibility before inspecting
payload shape, including for synthesized scheduled frames.

Specification declarations share lexical resolution and type checking with executable functions. A predicate contributes its braced body's Boolean tail to obligations. A `spec fn` contributes a typed model expression. A named `contract` with guarantees contributes a checked proof body. At a proof-use site the verifier establishes the requirements before importing verified facts. The native backend erases proof operations and retains ordinary guards that still have both possible outcomes. Staged evaluation runs with concrete inputs and cannot substitute for symbolic verification of a function's obligations.

Verified references and raw addresses have separate typed forms. A known raw address carries the same abstract place and permission as a reference. Opaque raw values have no place. Stack scope, ownership and relocation update backing storage identities, and both handle forms check that state at dereference. These facts are compiler state only.

The lexer preserves a `trusted C` body as a raw source span. The frontend lowers captures and `req`, `ens` and `perm` to typed interfaces. Verification checks caller state, invalidates facts about declared writes, and records the provenance of imported C facts. Summaries that depend on a foreign implementation are conditional and ineligible for persistent proof reuse. Native emission places the C body in a separate module translation unit with source line directives. The C compiler checks shared layouts and the driver separately compiles vendor sources. The optional foreign object cache keys the exact preprocessed C input independently of verification. [Foreign interface rules](FFI.md) · [Build and cache rules](NATIVE_BUILD.md)

Header indexing runs after source discovery and before ordinary import resolution. Clang extracts declarations once per explicit canonical header using the effective C options. The resolver installs declaration-only prototypes, records, aliases and constants with their C provenance. A separate semantic pass compares explicit signatures and record definitions. Typed-body reuse checks resolved C constants and type dependencies so a header value edit can invalidate the body that observed it. Native object reuse still depends on the preprocessed source snapshot. The frontend does not persist Clang AST dumps between checks.

[Verification obligations and evidence](VERIFICATION.md) defines the proof boundary separately from these implementation choices.

The verifier records reachable parameter-relative reads and writes, allocation, and storage release. Verified callee footprints are translated through actual arguments and participate in caller proof keys. Iteration bounds are checked structurally from supported loop lowering. The verifier publishes a CFG branch outcome only after complete, strict verification establishes the same result at every reaching abstract state. The proof cache reconstructs these facts against current typed IR. The linter and native emitter consume that evidence without rerunning the analysis.

The verifier evaluates a bounded abstract state over the control-flow graph. State records local slots, storage roots, aggregate projections, allocation identity and invalidation, initialization, pointer permissions, option presence, and available numeric intervals and relations. A single CFG block ending in a return uses a direct verifier path. General CFGs use the worklist. Plain value operations commonly use exact typed values or intervals. Pointer and projection operations inspect the relevant roots and address components. Boolean branches retain relevant facts, such as a specific index being less than a specific array length.

Both native backends prepare a runtime CFG from the completed verification result. This pass erases proof operations, prunes proven CFG edges while retaining effects, propagates simple values, and specializes concrete generic types. The verifier only publishes branch facts for complete, independently verified functions. Conditional foreign summaries remain distinct from those facts. Cranelift lowers the optimized CFG to SSA and emits a relocatable object. The C backend consumes the same CFG, and the driver compiles foreign C translation units separately. [Supported native operations and timing fields](NATIVE_BUILD.md)

Storage identity follows moves and pointer copies. Stack lifetime, destruction and relocation are represented separately from permission. Read-only call arguments must refer to live, initialized values. Callee preconditions are checked against the arguments. The initial call model can use signatures without interpreting callee bodies. Unsupported call effects stop verification. Typed functions summarize direct potential pointee reads and writes, heap allocation and invalidation, and pointer-carrying return types. The call boundary excludes pointer retention and admits the ownership transfers described below. A completed verified callee may accept one writable pointer to supported Copy data or two supported Copy slices with a full-extent disjointness precondition. At the call, proof checks run after argument evaluation and before a possible write effect. A possible write conservatively replaces the tracked contents of the destination and drops alias-dependent observations, preserving provenance, length and initialization. A verified write-free summary leaves the caller's memory facts intact. For a known write footprint, supported postconditions on checked references refine the post-call state. Function summaries combine conservative pointee effects from the typed call graph with heap effects from reached operations and calls. The JSON report exposes both direct and transitive flags.

Independent branch states remain separate. The worklist skips repeated states and uses fixed verification budgets. The current limits are 256 unique states per block and 4,096 per function. A budget exhaustion diagnostic rejects the function as unproven. The verifier records proven obligation codes and spans for the JSON verify command and keeps source spans on failed obligations and, where available, on allocation, pointer creation and invalidation events. Diagnostics include status, known facts, required conditions, reasons, repair suggestions and related locations. Assertions and loop invariants lower to explicit proof instructions. These instructions are consumed by verification and carry no runtime behavior. The verifier checks them against incoming state and adds facts after a successful proof.

Checked arithmetic preserves inexpensive strict relations, such as a successful subtraction of a positive integer being below its original operand. Option payload facts imported from a callee can remain conditional until the option's presence is established. Numeric relations keep their original value or backing-storage identities across assignments. Stores record write locations and replace affected values. Branch refinement inspects a read-only predicate, so a condition that mutates one of its operands cannot retrospectively justify pruning a path.

Proof quantifiers are a separate typed expression with a scoped proof binding. Known finite ranges instantiate a bounded set of predicates. No iterator, loop instruction or storage allocation is emitted for runtime. Each instance checks in an isolated proof state. Symbolic induction will need a separate analysis of loop effects and modified storage.

The session groups mutually recursive functions into strongly connected components and schedules those groups callee first. Groups in the same layer have no unresolved dependencies on each other, so large layers can check functions in parallel. Inside a recursive group, calls check declared preconditions. Postconditions are available to outside callers after the group completes. A verified callee's postconditions can refine the caller's abstract result after the caller proves its preconditions. For functions without declared postconditions, the checker joins facts from reached return states. It can export scalar constants and ranges, option tags, and scalar payload facts. The guarded literal optional-index pattern can relate a result to a read-only slice. Only verified summaries are published. Inferred contracts use the same caller-side refinement path as written contracts.

Local reports record reached calls after argument and precondition checking. Group completion uses those calls to propagate rejection to callers. Calls to a rejected function raise `HUE-M012`. The text verification command lists results callee first. JSON includes layers, typed call edges, verified contracts and summaries.

The intended extension point for a more expensive proof engine is an unresolved typed obligation with its span and incoming facts. A solver can establish a result only under the same language semantics and path conditions. An inconclusive result remains unproven.

## Incremental checks and performance

Timings distinguish source loading, std discovery and reads, lexing, parsing, module resolution, type checking and staged evaluation, proof execution, cache bookkeeping and diagnostic aggregation. Std discovery and reads are a subset of loading. Module resolution includes candidate probing and parse-cache reuse. Lex and parse report work performed by those stages on cache misses. Keep cold sessions, warm sessions, and single-function edits separate when comparing actual measurements. Use the benchmark harness to reproduce a workload on the target system.

`--repeat N` reuses a process-local session. The parser cache compares the canonical path, source ID and exact file contents before replaying syntax and syntax diagnostics. A shifted source ID forces a reparse so byte spans still address the correct file. The loader prunes sources no longer in the project. Module discovery, resolution, signatures and contract lowering run across the project each pass.

Typed-body reuse compares the exact function AST, its signature and each call path's resolved function ID and types. Bodies that expand proof calls are re-lowered so changes to definitions and their resolution are seen. The verifier can still reuse an unchanged lowered proof. Verification keys include the typed body, configuration, direct callee contracts and reached summaries. A successfully reverified callee can change implementation while preserving applicable caller proofs. Span or source ID changes can still invalidate otherwise equivalent entries.

Use `hue verify --proof-cache FILE --cache-explain --timings --json` for opt-in cross-process proof reuse. The compiler stores successful acyclic results with SHA-256 keys over the typed body, expanded predicates, resolved types and call contracts, completed dependency summaries, inference eligibility, verifier build and configuration. Proofs that rely on external assumptions still recheck across processes. A verified inferred bound, option-presence condition or scalar-update check is stored with the proof and its ordered origin spans. On reuse, the compiler rebuilds the typed conditions and publishes them before checking callers. A hit skips re-proving the callee under those conditions, never the requirement to establish them at calls. A caller's proof needs a separate matching key.

The format includes source positions and does not claim semantic normalization across arbitrary edits. It targets a trusted local compiler artifact directory. Checksums detect corruption, and externally supplied files are outside the trust model. `--clean` bypasses all caches, including reads and writes of the disk file. Cache reuse concerns proof verification only. No code generation or linker state is inferred from a hit.

Verification can distribute independent misses across workers. Reports retain deterministic order. Timings report parse, type and verification hits separately, and `--cache-explain` reports per-function decisions. [Measurements](../benchmarks/RESULTS.md)

A retained session can reuse the verified standard-library package across different application projects. The portable key compares the exact library paths and contents and the target, allocator and verification settings. Cached local reports contain no errors, and the library must be isolated from application functions. Spans and reached-call IDs are remapped to the current project. The callee-first pass recomposes summaries from those reports and the currently typed contracts. Libraries with generated files outside this key use the ordinary checker.

Forward verification records unresolved bounds and presence obligations at operations and reached call arguments. A backward step translates supported obligations to typed predicates over immutable entry parameters. Call forwarding substitutes actual arguments into the originating predicate. The session retries the full local proof with candidate requirements, so intervening effects and control flow must still establish the operation. It publishes only strictly verified summaries to later layers. Concrete violations, unrelated verification failures and vacuous inferred conditions block publication. Recursive components retain their declared preconditions for their internal calls. The cache records inference eligibility as well, so adding or removing callers cannot reuse a proof under a different entry policy. Verify JSON lists inferred requirements separately and keeps their source provenance. See [the language rules](SPEC.md#inferred-call-requirements).

Retained source text, macro expansion, staging and typed bodies follow the
current project in process, with one portable std snapshot. `--repeat`
selects a reusable session. `--timings` reports entry counts and the logical
bytes of retained source text.

Installed compilers also discover a [per-user cache](BUILD_CACHE.md).
The [shared std proof key](../crates/huec/src/session/persistent/standard.rs)
uses the same closed library layout as the session. It numbers library
files and functions by position within the package. A temporary copy of
the lowered body and each completed callee interface uses those positions.
The live verifier keeps the original IR. Reached calls and source spans in
stored reports use the same relative numbering. Restoration maps them back,
checks source ranges and current callee membership and rebuilds branch
evidence from live blocks. A separate hash domain keeps these entries apart
from ordinary project proofs in the same bounded snapshot.

Large source modules can reuse a parsed tree between independent processes.
The loader checks current source bytes, projection and span identity first.
It restores the same discovery requests and staging metadata as a fresh
parse. Current paths, dependencies, typed operations and policy remain
inputs to later phases. Syntax and Cranelift objects share a bounded blob
store with separate versioned directories. Each layer checks its own key.

The [pattern snapshot](../crates/huec/src/resolve/staging/pattern_store.rs)
binds emitted text and token origins to ordered source contents, compiler
identity, target, source OS, C ABI and qualified pattern declarations.
The resolver reconnects each site to a live declaration and checks the
current invocation span, resolved declaration, prefix and token arguments.
Only matching and substitution can be skipped. Recursive expansion,
budget accounting and expression parsing run even on hits. Sessions keep
using their own incremental expansion map.

For call-heavy modules [typed storage](../crates/huec/src/sema/typed_store.rs)
uses a third directory. A batch binds the compiler, target projection,
module numbering, expanded declarations and fresh signatures. Each entry
contains locals, blocks, the optional iteration bound and the same
dependency observations used by the retained session. Restore current
signatures and recompute effects, calls and staging flags. Recheck the
dependencies before accepting a body. Fold staged expressions and check
contracts afterwards. No proof status is inferred from typed reuse.

Persistent proof keys hash typed content and resolved dependency interfaces
using SHA-256, seeded with the compiler build identity and verification
configuration. Private snapshots index one proof per function. Shared
snapshots retain variants by fingerprint. A truncated key indexes the
entry and a full fingerprint match is required to use it.

An unchanged shared reader compares the complete candidate entries with
the validated read snapshot. Writers recheck the latest snapshot under
lock. Admission uses the same bounded JSON encoder as private caches.
Current proofs precede older variants for admission. Byte ranges allow
the writer to restore numeric key order for the checksum without encoding
the selected entries again. Atomic writes use one bounded staging slot.
A process facing an active writer at open verifies independently.
`hue cache stats FILE` reports size and entries. `hue cache prune FILE`
removes a recognized snapshot and recovers its staging slot. See
[native builds and artifact ownership](NATIVE_BUILD.md).

## Host executable builds

The host emitter consumes the final typed CFG and verification summaries. It visits concrete runtime calls, emits target-independent C11 for supported value representations, and preserves language evaluation order. Compile-time directives have already been verified. A host toolchain compiles and links temporary C and object files, and Hue publishes the binary only after successful linking. Frontend, emission, code generation, and linking have separate timings. The [host build model](NATIVE_BUILD.md) lists supported operations and the toolchain trust boundary.

The build driver accepts a target-compatible linker independently of compilation. On Windows it keeps the bundled target headers and startup libraries when a build supplies `--linker`. A future direct backend can consume the same verified CFG and hand object files to the target's link stage.

## Allocation-effect boundaries

Verified function reports also carry parameter-relative write footprints. The verifier resolves direct writes and maps completed callee footprints through actual storage provenance. A disjoint field keeps its established facts across a call. Unresolved array projections widen to the containing array or slice. See [inferred memory effects](WRITE_FRAMES.md).

C declarations enter normal symbol resolution and carry the selected ABI and an optional trusted contract on the typed signature. Declaration summaries have no body proof. A reached foreign call checks its Hue arguments and records use of the boundary separately from allocator assumptions. Call summaries propagate this dependency to callers. The selected profile and link inputs enter verification cache keys.

Shared construction goes through the same allocation policy as unique ownership. Retain, watch, upgrade and borrow have local typed IR operations. A tracked shared storage root has counts alongside its payload state. CFG state compaction preserves both live blocks and invalidated roots still named by pointers. Releasing a handle changes the appropriate count. The final strong release records payload invalidation before recursive cleanup. The final release of either kind deallocates the control block. Ordinary storage roots carry no count state.

The type checker resolves call markers against effect-bearing signatures and function values. Typed call nodes preserve the interface effect. For a trait implementation, the body permission is tracked separately from the public call effect. Known indirect targets use the same call proof path as named calls. References add conservative scheduling dependencies, while the verifier records the targets reached by actual abstract execution.

The Memory Checker checks reached allocation, resize and call effects, and records deallocation separately. Group completion propagates the reached effects and allocator assumptions through call edges. Ordinary signatures expose the allocation-free guarantee. An `@fn` interface is conservative even when a particular body reaches no heap operation. Compilation folds supported staged values before recording runtime effects. A rejected declaration can include a bounded trace through reached call edges to an originating heap operation.

The typed-body cache keys on the resolved target effect. Proof reuse includes effective callee contracts and reached dependencies. Ownership-taking and returning calls require a completed strict summary. Calls that fail this check retain a dependency so editing a callee can invalidate the prior rejection. The abstract owner model checks that every live allocation is either reachable from the returned owner or released. The caller reconstructs the supported initialized owner shape and treats aliases to transferred inputs as invalid.

## Diagnostics and tests

`symbols --json` exposes source declarations, record field names and spans, and typed function parameters and locals. This interface supports frontend tooling experiments. Use-to-definition queries and a language-server transport remain future work.

`Diagnostic` carries its code, primary span, proof status where applicable, and separate known, required, reason, help and related fields. JSON adds file, line, column, end position and a source excerpt. Text uses the same data.

Test lexing and precedence separately from project discovery. Exercise semantic errors and proof failures with source fixtures. Compare incremental and clean outcomes after an edit. Keep performance probes separate from correctness tests, with target, build profile and workload stated alongside timings.

## Bounded storage layout

Data-stack IR retains the fixed capacity and reserves aligned native backing for an independently growing local. The ordinary Memory Checker tracks its initialized prefix and alias lifetimes. A project check reuses the call-graph layers to reject recursive and indirect reentry. This check runs even when individual proofs come from cache, so changing only a callback or caller cannot silently admit a conflicting activation. [Data-stack arrays](DATA_STACKS.md)
