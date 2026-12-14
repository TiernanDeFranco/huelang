# Hue examples

Run from the project root with `cargo run -- check <path>`. Use `verify --json` for proof reports and diagnostics.

| Path | Result |
| --- | --- |
| [contract_calls.hue](contract_calls.hue) | Demonstrates a proven caller, a rejected call, and a runtime guard whose return proof justifies indexing |
| [memory_relationships/](memory_relationships/README.md) | Runnable memory catalog: guards, aliases, initialization, ownership, handles, suspension and worker boundaries, with pinned rejection cases |
| [linked_list/](linked_list/README.md) | Proves successor preservation and tests stale handles after a list splice |
| [initialized_prefix/](initialized_prefix/main.hue) | A separately verified producer initializes exactly a runtime-sized prefix of a fresh array |
| [failure_types/](failure_types/README.md) | Diagnostic guide, paired memory fixes, and native behavior oracles |
| `native/` | Builds a verified host executable with overlapping writable aliases, source std, and a compile-time function |
| `recoverable_heap/` | Requests a scalar owner, handles allocator refusal, and checks cleanup through transfers |
| `scoped_allocation/` | Selects Heap and Refuse across module and block scopes and releases a Heap owner after restoring the default |
| `owned_buffer_growth/` | Requests a larger fixed buffer and keeps the original backing live when the request fails |
| `manual_storage/` | Implements a source allocator, checks aligned reservations, and rejects stale arena and pool coordinates |
| `static_storage/` | Tracks a cross-module scalar static through guarded writes, `old` postconditions, and inferred static effects |
| `trait_collections/` | Compares static dispatch over concrete values with ordered borrowed trait dispatch and verified result bounds |
| `borrowed_shapes/` | Exercises dynamic witness tables, scalar and unit method slots, and direct calls for a known witness |
| [paired_slices/](paired_slices/README.md) | Checks fixed arrays, runtime slice pairs, helper guarantees, and disjoint writes without per-element guards |
| `symbolic_loop/` | Proves a runtime-sized slice loop's bounds and shares a verified length guarantee with its caller |
| `parallel/` | Joins two independently checked scalar jobs through a trusted hosted adapter |
| `native_layout/` | Checks field offsets, padding and minimum alignment against the emitted native representation |
| `inline_scene/` | Uses a fixed-capacity inline arena with generation-checked scene links |
| `valid/buffer_edit.hue` | Uses generic replacement and removal on caller-owned optional slots |
| `modules_and_packages/` | Uses both conventional entry files, grouped imports, aliases, and a re-exported dependency type |
| `package_c/` | Builds a locked local dependency graph with a C-backed library and explicit foreign trust |
| `file_io/` | Writes and reads a binary file using scoped handles and bounded buffers |
| [staged_binary_reader/](staged_binary_reader/README.md) | Folds wire offsets at build time and verifies a decoder with one runtime length check |
| `binary_io/` | Checks endian fields, LEB128, ZigZag, alignment and bit fields |
| `compression/` | Checks bounded Zstandard and DEFLATE, streaming progress and verified RLE |
| `packed_animation/` | Quantizes samples, chooses bit widths and decodes a frame by offset |
| `verified_game/` | Verifies baked level bytes, a health contract and field permission, a fixed loop bound, and redundant versus necessary guards |
| `valid/spec_contracts.hue` | Composes a pure model value, named proof, std predicate and staged constant |
| `valid/inventory_contracts.hue` | Composes item and inventory predicates with a bounded proof over the slots |
| `valid/trait_models.hue` | Checks inherited requirements, guarantees, and permissions against a concrete trait model |
| `invalid/false_reusable_proof.hue` | Rejects a named proof whose requirements contradict its asserted guarantee |
| `valid/permissions.hue` | Checks read and write effects across calls and aliases |
| `reflected_writer/` | Generates and checks an allocation-free writer, preserves disjoint field facts, and handles a short buffer explicitly |
| `serialize_trait/` | Calls `.serialize` for a derived writer with skip and rename metadata and a handwritten legacy format |
| `invalid/generated_write.hue` | Rejects a reflected out-of-bounds store and traces it to its quote, attribute, and input record |
| `valid/std_inline_buffer.hue` | Freestanding Hue-source buffer helpers with caller-owned storage and explicit full handling |
| `valid/slot_map.hue` | Freestanding inline entity storage with a caller-selected capacity and stale-key checks |
| `valid/ffi.hue` | C layout, link metadata and a bounds-checked wrapper with an explicit foreign trust contract |
| `inline_c/` | Builds a host executable with imported C sources and headers, a checked wrapper, file-scope helpers, inline C expressions and a C-layout record write |
| `valid/aliasing.hue` | Independent and copied writable pointers alias one initialized element |
| `valid/slice_aliases.hue` | Overlapping and nested writable array views share one backing. Builds as a native executable. |
| `valid/slice_arena.hue` | Range views into a fixed arena record with a checked helper and explicit write permissions |
| `valid/values_references.hue` | Allocation-free sequential writable references and known raw-pointer access |
| `valid/reference_first.hue` | Initializes typed raw storage and uses verified references in application code |
| `valid/reference_arena.hue` | Checks indexed arena provenance before converting typed addresses to references |
| `valid/callee_first.hue` | Array bounds proven with a callee postcondition |
| `valid/contracts_and_options.hue` | Guards, call contracts, postconditions, optional extraction, and lazy fallback |
| `valid/verification_composition.hue` | Required bounds, safe wrappers, optional payload guarantees and length-minus-one contracts |
| `valid/std_guards.hue` | Source std imports, caller and callee bounds handling, and an inferred private requirement |
| `engine_scene/` | Vector and transform records, field aliases, static trait contracts, constructor macro, Option matching and mesh cleanup |
| `representative/` | Multi-file application using source std, arrays, aliases, proofs, options, a macro and compile-time evaluation |
| `valid/inferred_memory_requirements.hue` | Equivalent caller and callee guards, forwarded slice bounds and option presence, and surviving writable aliases |
| `invalid/memory_requirement_*.hue` | Contradicted or unknown calls, invalidated facts, and entry requirements that cannot repair a defect |
| `valid/expression_facts.hue` | Computed bounds and returns, mutable scalar facts, branch narrowing and alias guards |
| `invalid/expression_bounds.hue` | Exact fixed-array violations, unknown bounds and facts invalidated through aliases |
| `assumed-allocation/invalid_heap_expression_bound.hue` | Exact heap-array violation after growth |
| `invalid/expression_failures.hue` | Concrete overflow, zero divisor and known versus unknown optional extraction |
| `valid/inferred_contracts.hue` | Literal and guarded optional return facts inferred across calls |
| `valid/quantified.hue` | Bounded universal proofs, nested ranges and empty ranges |
| `valid/trait_refinement.hue` | Checked weaker trait requirements and stronger guarantees |
| `valid/directives.hue` | Bracketed proof directives and a verified read-only slice postcondition |
| `valid/trait_contracts.hue` | Static trait dispatch with inherited and checked contracts |
| `valid/staged_functions.hue` | Compile-time function calls, a block with a loop, and an explicit optional result |
| `valid/pattern_macros.hue` | Multiple typed patterns, variadic repetition and nested expansion |
| `invalid/macro_type_error.hue`, `invalid/macro_memory_error.hue` | Generated code rejected with origin traces |
| `invalid/macro_no_match.hue`, `invalid/macro_ambiguous.hue`, `invalid/macro_cycle.hue` | Matching and cycle diagnostics |
| `valid/compile_time.hue` | Closed compile-time values, Unicode scalars and UTF-8 byte lengths |
| `valid/loops.hue` | Scalar `while` invariant and inline-array iteration |
| `valid/modules` | Filesystem module, package-visible function, and local import |
| `assumed-allocation/allocation_effects.hue` | `@fn`, postfix calls, prefix allocation, nested owners, local function values and allocation-free release |
| `assumed-allocation/heap_aliasing.hue` | Heap aliasing with `--assume-allocation-success` |
| `assumed-allocation/heap_values.hue` | Explicit owned allocation, verified scalar contents from a call, and owner move and cleanup |
| `assumed-allocation/shared_ownership.hue` | Local and Atomic handles, ownership moves, observer upgrades and deterministic shared cleanup |
| `assumed-allocation/owning_options.hue` | Nonconsuming option tag tests, moving payloads, lazy fallback and temporary cleanup |
| `assumed-allocation/cleanup.hue` | Heap cleanup on both return paths with `--assume-allocation-success` |
| `assumed-allocation/owner_move.hue` | Pointee stays live across an ownership transfer with `--assume-allocation-success` |
| `assumed-allocation/invalid_after_destroy.hue` | Stale pointer after early destruction with `--assume-allocation-success` |
| `assumed-allocation/invalid_after_resize.hue` | Stale pointer after `push@` with `--assume-allocation-success` |
| `invalid/` | Rejected reads, writes, lifetimes, bounds, extraction, and calls |
| `valid/checked_lookup.hue` | Guards a runtime index and proves the callee bounds requirement |
| `invalid/unproven_bounds.hue` | Rejects an index without a proven bound |
| `invalid/known_bounds.hue` | Rejects an index known to be out of bounds |


Allocator fixtures in `invalid/` distinguish a missing freestanding allocator from a selected custom allocator that still needs a verified adapter. `assumed-allocation/owned_text.hue` checks the hosted heap text path under the allocation-success assumption.

```powershell
cargo run -- verify examples/valid/inferred_memory_requirements.hue --json
cargo run -- verify examples/valid/expression_facts.hue --json
cargo run -- verify examples/invalid/expression_bounds.hue --json
cargo run -- verify examples/valid/inferred_contracts.hue --json
cargo run -- verify examples/invalid/alias_clobbers_fact.hue --json
cargo run -- check examples/invalid/quantified_counterexample.hue
cargo run -- parse examples/planned/copy_prefix_induction.hue
cargo run -- verify examples/inline_c --json
hue build examples/inline_c --out inline-c.exe --allow-trusted-c pkg::main
```

`inline_c/` verifies conditionally on its declared foreign guarantees. On Windows, run the native example with the packaged Hue toolchain. Its `main` returns zero when the linked C and Hue code produce the expected results. [C interoperability guide](../docs/FFI.md)

`c_imports/` imports the `Channel` typedef and `OPACITY_MAX` enum constant from a C header. An explicit trusted contract makes the imported clamp function usable from Hue. A trusted inline block calls a header-only helper in the same project. [Opacity example](c_imports/main.hue)

`native_proofs/` gives the same bounds condition two jobs. In `get`, the declaration already guarantees it, so native emission can remove the repeated branch. In `lookup`, the branch establishes the condition for a caller-supplied index, so it stays in both native backends. [Proof-aware native example](native_proofs/main.hue)

The files in `planned/` parse and are expected to fail verification. They exercise the target proofs for inductive invariants and disjoint ranges over writable slices.

Use `hue expand examples/valid/pattern_macros.hue --json --timings --repeat 2` to inspect generated expressions and warm expansion cache hits. The planned `procedural_query.hue`, `custom_derive.hue` and `script_registration.hue` fixtures parse and reject execution pending their respective stages.

The [planned query template](planned/query_patterns.hue) illustrates generated generic paths. The current frontend can parse the macro and match its typed arguments. Generated generic application still needs ordinary generic expression support.

The representative application verifies with `hue check examples/representative --assume-allocation-success`. Strict freestanding standard-library examples live under `tests/pass/`. The [std guide](../docs/STANDARD_LIBRARY.md) lists the source interfaces available today.
