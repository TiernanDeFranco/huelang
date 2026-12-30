# Feature roadmap

See [systems development](SYSTEMS.md) for the working baseline, dependency
order, acceptance tests and current evidence.

## Implemented frontend foundation

- [Record invariants](RECORD_INVARIANTS.md), including checked mutation boundaries and common facts at optional fallback joins.
- [Verification audits](VERIFICATION_AUDIT.md) for explicit checks, trusted premises and single-read bounds opt-outs, including CI comparisons and supported test instrumentation.
- [Windowed induction](SYMBOLIC_LOOPS.md#moving-initialized-ranges) for generic disjoint and overlap-safe copies. Snapshot equality remains a test oracle.
- `req`, `ens`, `inv` and `#assert` for function obligations, loop invariants and local proofs. `cost` checks a resource bound; ordinary memory effects are inferred. Bracket directives cover configuration and proof obligations.
- Ordinary semantic and memory checking of supported concrete trait implementations. Static trait method resolution, contract inheritance and simple scalar contract implication.
- Read-only trait specification methods and associated predicates with sealed defaults or implementation-provided bodies for concrete models.
- Checked static dispatch for a single trait-bound type parameter, including concrete trait arguments and implementations from separate packages.
- Exported scoped implementations, module-local `use impl` choices and provider-qualified calls. Nested bound calls retain implementation bindings and check declared trait guarantees before concrete refinements.
- Borrowed existential trait references, read-only descriptor slices, move-only inline trait values and local erased owners. Both native backends specialize supported forwarding calls with a known witness. Dynamic calls verify supported scalar trait contracts. [Trait collections](TRAIT_COLLECTIONS.md)
- Recoverable native growth for local arrays of supported concrete values, inline trait values, borrowed descriptors and erased heap owners. Append preserves insertion order and keeps the original backing on refusal. [Growable shapes](../examples/growable_shapes/README.md)
- Inferred slice bounds and option presence requirements, including propagation through wrappers and checked writable calls with conservative write effects.
- Callee-first verification with literal and guarded optional return summaries, bounded proof quantifiers, pointer provenance, nonexclusive writable aliasing, checked arithmetic and deterministic cleanup.
- Typed compile-time scalar and optional calls and blocks, declarative expression macros, and bounded procedural record attributes with resolved field queries and one generated function.
- Inferred parameter-relative write footprints. Callers can retain facts about disjoint record fields.
- [Access checks and inferred effects](PERMISSIONS.md) for parameter-relative reads and writes, allocation and storage release, with concrete callee evidence.
- Proof-only [direct iteration bounds](RESOURCE_BOUNDS.md) for fixed arrays and static ranges, verified during lowering.
- Proven requirement and repeated assertion redundancy, `hue lint` with rechecked entry-file fixes, and native lowering of proven CFG edges and spare-capacity appends.
- Promoted nonescaping scalar storage through verified typed aliases. Preserved disjoint storage facts through bounded indices and precise call effects. [Memory optimization](MEMORY_OPTIMIZATION.md)
- Declared byte assets with fresh snapshots, staged queries and hashed input manifests.
- Source `Serialize` trait, i32 record derivation, and shared dot-call dispatch for derived and handwritten implementations.
- Erased ghost scalar bindings and projected entry snapshots. A verified i32 writer combines reflection, generation, effects and Hue-source recoverable outcomes.
- Targeted `hue query` JSON for resolved record fields, callers, callees, contracts, proof sites, and verified effects.
- Concrete records, verified field projections and destruction, concrete record trait implementations, exhaustive bool and Option matches, and frontend symbol inspection.
- Verified Hue-source std modules and target capability checks, character and text forms, and allocator selection.
- Cached project checks and reusable std proofs, source regressions, and cold-CLI and incremental benchmarks on a representative project.
- Independent bounded reference checks, separate allocation-assumption traces, and nonconsuming tag checks on owning options.
- Computed expression facts in bounds checks, inferred entry requirements and joined return contracts. Repairs distinguish known contradictions from missing facts.

The [frontend milestones](FRONTEND_MILESTONES.md) record the research and order of work. The current subset includes Copy tuples, one-level irrefutable product destructuring, nominal data enums with unit, tuple and named variants, exact variants, and a source `Result<T, E>` for supported Copy payloads. [Language rules](SPEC.md#enums)

Checked allocation effects now cover direct calls, known indirect targets, concrete trait methods and heap growth. Next work covers opaque callback contracts, generic instantiation effects, checked custom cleanup and allocator adapters.

- Inline `SlotMap<T; N>` for self-contained Copy values.
- Source API docs and verified documentation examples. The first std clone helpers separate may-allocate cloning from copying into existing storage.
- Generic Hue-source push and lookup for caller-sized inline buffers of optional Copy values. Direct calls infer type arguments from ordinary arguments.
- Sequential shared ownership and observation with source-resolved `Local` and `Atomic` modes, checked counts, and final-release pointer invalidation. Native output for fallible thread-confined owners with bounded temporary sharing. [Shared ownership elision](SHARED_ELISION.md)
- `ffi` imports, library groups, verified scalar definitions and native exports, with target ABI selection and independent linker names. Clang binding generation covers a restricted C declaration subset.
- `use C` for project C sources and headers, inline `trusted C` bodies, and native `trusted ffi` calls with checked boundary conditions. Host builds check shared layouts and expose conditional guarantees and a module-level trust policy.
- Scalar C callback bindings, verified Hue callback targets, and a scoped nullable C-owned handle protocol without runtime ownership tracking. Named opaque C pointers, multi-handle borrows and factories borrowing existing handles work without a `void *` shim.
- Hosted file and directory adapters, verified byte and bit I/O, bounded buffered and streaming Zstandard and DEFLATE, and verified RLE and short LZ4 literals. The next asset-I/O steps are transferable file ownership, growable buffers at call boundaries, generic I/O traits, and verified LZ4 match expansion.
- Clang-driven header bindings for named records, arrays, typed signatures, typedefs and integer constants. Explicit trusted declarations are checked against matching imported prototypes. Header parsing, typed proofs and native object reuse have separate dependency boundaries.
- Caret raw pointers with checked provenance, explicit reference conversions, and distinct unknown-address diagnostics. Whole-object Copy initialization and checked raw read and initialization interfaces. Reference-first lint suggestions for proven locals and private parameters. Verified scalar owner-return facts and straight-line writable integer update summaries.
- Braced `contract` bodies for generic predicates, associated trait predicates and reusable proofs. `spec fn` model values, short-circuit implication, scalar entry snapshots and typed memory queries. Runtime range loops use bounded invariant checking.
- Opt-in persistent proofs for verified acyclic checks without external assumptions, including checked inferred requirements. Per-function cache decisions and clean mode.

- Fallible hosted scalar ownership, deterministic native cleanup, and forced allocation-refusal tests on both backends. [Ownership example](../examples/recoverable_heap/README.md)
- Symbolic counted loops, arbitrary-member range quantifiers and stable slice-length guarantees through verified writable calls. [Proof rules](SYMBOLIC_LOOPS.md)
- Scoped isolated scalar workers with a trusted host join. [Boundary and effects](SCOPED_THREADS.md)
- Shared x64 record layout calculation, minimum alignment, and compile-time layout queries. [Native example](../examples/native_layout/main.hue)
- Source generic buffer replacement and removal. A native inline arena example demonstrates generation-checked scene links. [Scene example](../examples/inline_scene/main.hue)
- Deterministic local package manifests and checked graph lockfiles, including mixed Hue/C dependencies. [Package format](PACKAGES.md)

## Verification and effects

- Extend direct scalar statics to verified addresses and aggregate layouts. Add synchronization rules before admitting shared mutable static access. Include static effects in persistent proof snapshots. [Current static subset](STATIC_STORAGE.md)

- Extend the reference model to projection and modular effect cases. Develop a simulation argument for each abstract transfer and verify summary and cache composition.
- Extend relational proofs beyond two-edge ordering, improve disjunctive numeric facts, and carry capacity facts through verified array interfaces.
- Extend scalar `old(...)` observations to supported aggregate snapshots and strengthen array and aggregate facts.
- Extend trait implication beyond conjunctions, simple intervals and structural proofs. Verify interface effect inclusion. Specify default method bodies, generic trait obligations, implementation coherence and dispatch beyond the concrete subset.
- Check associated models abstractly for generic trait callers. Track model facts across mutable receiver effects and support richer specification values and proof laws.
- Extend effect inference for element ranges, opaque trait calls, retained I/O, and additional ownership transitions. Extend resource bounds to symbolic lengths, nested loops and modular callee costs.
- Extend pointer and field provenance, partial moves, checked retention, invalidation effects and precise read and write sets. Use these to prove more entry-state requirements and import verified writable postconditions.
- Extend whole-object raw contracts to range and lifetime effects. Define raw pointer arithmetic and address-returning interfaces before widening the verified address subset.
- Widen the counted-loop rule to more control flow and tracked mutation patterns.
- Add inductive processed-region contents and extend the current two-writable-Copy-slice `Disjoint` rule to broader interfaces. Graduate [fill](../examples/planned/fill_induction.hue) and [prefix copy](../examples/planned/copy_prefix_induction.hue) from parsed targets to verified regressions.
- Extend proof transfer within recursive groups after establishing their call and effect boundaries.
- Measure directory probing and content-safe change notifications on larger source trees. Profile arena layout and identifier interning once compiler data work dominates.
- Normalize proof cache keys across source-span shifts and widen persistence to checked recursive groups. Measure large projects before optimizing disk-cache overhead.

## Compile-time programming

- Extend typed staging to resolved generic specializations, richer value types and effect summaries.
- Extend bounded record attributes and quote interpolation to shared typed staging, procedural expression macros, structured syntax collections and cross-module hygiene.
- Add declaration output, attribute ordering and verification of generated implementations. Define registry syntax and support field-checked trait derivation.
- Add syntax and semantic reflection, structured asset parsing and richer explicit build dependencies. Track cycles across expansion, type queries and evaluation.

## Standard library, storage and runtime

- Implemented bounded scope-local `[T]`, proved and fallible append, pop, stable views across growth, shared slice APIs and native backing on C and Cranelift. Source storage budgets, freestanding checking and C-backed QEMU firmware linking are available. [Data-stack arrays](DATA_STACKS.md)
- Plan region sharing across disjoint lifetimes, per-thread and recursive activation strategies, destination-passing returns and variable-size aggregates. Extend the QEMU image's static RAM and reserved-stack report with checked peak stack bounds and support for more targets.

- Add owner transfer and verified insertion and removal effects at collection boundaries. Design source generic hash maps with existential entries and checked rehash and invalidation. Evaluate type-grouped storage and batch APIs against inline slots, boxed values and enum baselines. Authorize reordering only when the program permits it or verification establishes order-independent behavior. [Representation design](TRAIT_COLLECTIONS.md#owning-storage-design)

- Extend generic data enums and source `Result<T, E>` beyond Copy payloads. Keep the built-in `Option<T>` until a source declaration can retain compiler-checked extraction, owned payload moves and lazy fallback.
- Add capacity-generic inline arrays and initialization with `[None; N]`.
- Build a capacity-generic `InlineBuffer<T; N>` wrapper over the existing allocation-free slice helpers.
- Extend the freestanding capability checks beyond reachability for `std::fs`. Add target services and custom board manifests.
- Extend the scoped Heap, Refuse and named fixed-slot model to runtime and caller-backed owning providers. Define provider bootstrap, instance identity, uninitialized ranges, and typed errors for general allocation and growth. Preserve provider identity through growth and destruction. [Current allocation subset](ALLOCATOR_SELECTION.md)
- Brand arena and pool reservations with issuer identity and connect their reset epochs to derived reference lifetimes before exposing owned regions or escaping views. [Current source APIs](MANUAL_STORAGE.md)
- Implement source-level arrays and collection APIs where the language can express their representation and effects. Specify storage contracts for text growth, path conversion and hash table entry invalidation. The [standard-library design](STANDARD_LIBRARY.md) records the planned encoding and map key rules.
- Connect user-defined `Copy`, `Clone` and `Drop` to compiler ownership and deterministic field cleanup.
- Define fallible shared construction and modular count effects for handle transfers. Add verified allocator and custom destruction support before enabling general source shared implementations. Define atomic publication and final-release ordering before admitting cross-thread use.
- Extend C bindings to more enums and constants and typed callback data. Specify variable-length foreign borrows, retained Hue pointers, transferable foreign ownership, and wider callback protocols before admitting them. Define atomics, data race exclusion, memory ordering and thread lifetimes for shared-memory concurrency.
- Specify allocator reentrancy and retain the existing failure guarantees when extending recoverable resize to user-supplied providers.

## Execution

- Implemented a first host executable path for strictly verified allocation-free code. Development and release share the verifier and differ in host compiler optimization. Intermediate C and object files use one recoverable scratch slot per output directory.
- Define the target ABI and lower typed IR to a backend with matching arithmetic, storage identity, allocation outcomes, evaluation order and cleanup.
- Direct Cranelift object emission on x86-64 with an opt-in backend switch, verified type specialization and resolved indirect calls. The shared optimizer uses published CFG facts and simple local reductions. Windows pure Hue links through bundled LLD without Clang.
- Extend native lowering from local growable owners to general aggregates and cross-function transfers. Widen the supported C-callable exports, generic shapes and platform integration. Add measured optimizer passes for additional proof facts where machine-code and compile-time results justify them.
- Specify packed access and explicit vector operations before extending layout controls. Use region-proven disjointness to authorize particular transformations only after verifying their scope and effect assumptions.
- Reduce measured host compilation cost. Compare compact emission and parallel compilation units against a lightweight direct backend before choosing a wider execution strategy.
