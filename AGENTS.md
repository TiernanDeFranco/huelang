# Hue development

Start with [systems status and milestones](docs/SYSTEMS.md), the
[specification](docs/SPEC.md) and [architecture](docs/ARCHITECTURE.md).
Check `git status --short` and preserve unrelated changes. Use a compiler
built from this checkout with the same std sources. Set `HUE_STD_PATH` to
an absolute std directory only when intentionally selecting a snapshot.

## Verify the implementation

1. Run `hue verify PROJECT --audit --json`. Inspect `diagnostics` first,
   followed by `audit.summary`, `audit.functions` and `audit.sites`.
   Use `--deny-trust --deny-unchecked` for projects that require independent proofs.
   Use `--audit-baseline reviewed.json` to reject new or changed premises
   and new dependencies. Keep the reviewed manifest separate from CI output.
2. Read the failing span, `required`, `known`, `related` and any analysis
   limit. A concrete `VIOLATION` calls for a reproducer. `UNPROVEN` can
   mean missing facts. Even `contradiction: true` in an abstract state
   may lack a concrete path. Recheck edits with `--clean` and compare
   with `--cache-explain` on a warm verification.
3. Prove the narrowest useful fact. Use an ordinary guard for recoverable
   input, `req` for caller obligations, `ens` for guarantees and `#assert`
   for an erased local proof. Use a pure [contract or checked proof](docs/CONTRACTS.md)
   for repeated reasoning. Restore [record invariants](docs/RECORD_INVARIANTS.md)
   before exposing a partially updated value. `#check` deliberately adds
   a terminating guard where the input is unknown.
   For a [partly initialized inline array](docs/RECORD_INVARIANTS.md#initialized-inline-prefixes),
   start at zero length. Write the next complete slot immediately before
   incrementing the length. Slice only the initialized range. Verify
   `examples/inline_buffer` with both deny flags.
   For [paired columns](docs/RECORD_INVARIANTS.md#paired-columns), compute
   inputs before the adjacent appends. Test each array's write limit and
   reject a helper, proof or early return between halves. Run the same
   audit on `examples/paired_store` and include `--test nested_prefix`.
   For [sparse lookup](docs/CONTRACTS.md#successful-lookups), prove both
   directions for the same present result. Recheck after any write that
   might alias the table. Run `--test lookup_witness`, the cache tests
   and both deny flags on `examples/sparse_store`. Test reuse with an old
   key and check a fault on the last model step.
   For generation reuse, keep the last issued counter per slot and
   retire it on `next_generation` exhaustion. Test both u32 boundaries
   and query every prior handle after repeated reuse. Run `cargo test
   --locked --test proof_contracts guarded_arithmetic` for the
   [guarded equality](docs/CONTRACTS.md#guarded-integer-postconditions).
   For `advance_generation`, check an offset window and replay the
   retired generation against the same table. Keep native fault exits
   85, 87 and 88 in `std_stress`.
   Keep sparse generation history aligned with sparse entries. Initialize
   both lengths at zero and append both cells together. Run `cargo test
   --locked --test inline_prefix_cache sparse_` plus native issuance
   controls 96 and 103. Check exhaustion after the u32 maximum.
   For [replay](docs/CONTRACTS.md#advancing-a-stored-generation), run
   `cargo test --locked --test lookup_witness --test inline_prefix_cache replay`.
   Check the returned tag and each cell separately. A refusal can write.
   Include a pending result invalidated through an alias and a shifted window.
   For [option arithmetic](docs/CONTRACTS.md#exact-arithmetic-in-a-present-option),
   test the copied result, changed input, unrelated option and absent path.
   Run `cargo test --locked --test proof_contracts present_arithmetic`.
   For [insertion](docs/CONTRACTS.md#preserving-a-live-row-across-insertion),
   check both nondecreasing lengths and exact writes on every path.
   Keep full stores legal inputs. Run `cargo test --locked --test
   inline_prefix_cache insertion_` and test an offset slice and a
   write before returning false. Use `insert-grid` for native cases.
   Run `occupied_public` for [same-slot rejection](docs/CONTRACTS.md#rejecting-an-occupied-insertion).
   Change just the occupancy guard and check the warm caller loses the
   proof. Include early success without a write and writes on refusal.
   Use `occupied-grid` to test all three generation comparisons.
   For [removal by row](docs/CONTRACTS.md#entry-fields-as-slot-indices),
   use the entry key to name each allowed sparse write. Prove the moved
   row only when it survives. Run `--test entry_fields` and test a
   different live key through the public read API after removal.
   For [removal by key](docs/CONTRACTS.md#preserving-a-key-across-removal),
   check the tail's inverse before moving it. Prove both a stationary
   key and a moving tail on the same method body. Run `cargo test --locked
   --test inline_prefix_cache removing_by_key`. Keep refusal paths and
   stale-cache edits in the test. Include a stale generation at the
   same slot and recheck the live occupant before the next mutation.
   Run `cargo test --locked --test inline_prefix_cache refusal` for
   public calls. Keep the field set fixed when adding a refusal write.
   Run the same suite with `stationary_key` for success. Test a second
   write at the **new** tail and a weakened inverse guard with unchanged
   field effects. Check exits 31, 32, 33 and 37 in std stress.
   Run `python -B benchmarks/systems/sparse_refusal.py HUE grid` on a
   staged Windows release to compare code and run all 56 survivor cases.
   Use `moving_tail` for the public relocation tests and `moves` for
   all 24 moves. Drop each helper copy or repair independently. Verify
   the caller rejects a wrong origin even when field writes match.
   Run `cargo test --locked --test inline_prefix_cache unrelated_live_key`
   for arbitrary distinct requests. Keep the observed mapping valid
   without assuming anything about the requested inverse.
   Use `stale_public` for definite refusal and `stale-grid` for 40 native
   cases. Change the lookup generation alone and check that warm and
   clean callers both lose the proof. Recheck after alias writes.
   Test an early success without a write and a stale generation.
4. Preserve failing tests, including false helper and edited-cache probes.
   Never add trust or assume allocation success merely to pass a check.
   Reserve `#[trust(condition, reason = "...")];` for a reviewed external
   scalar premise. Check it at the boundary in an instrumented test build.
   A single unchecked read supplies no logical fact. Never use it for
   speed without comparing generated code and measuring the hot path.
   For a reviewed foreign implementation document its reason, exact effects,
   failure cases and caller requirements. Follow conditional dependencies
   through the [audit](docs/VERIFICATION_AUDIT.md). Test supported scalar
   postconditions with `hue build PROJECT --instrument-trust --json`.
   For a C length result, exercise the exact fit and violate the slice
   limit and caller budget separately in a private copy. Also test an
   in-range wrong answer. Run `--test stdlib_compression --test
   trust_instrumentation -- --include-ignored` for working controls.
   Never use an arbitrary pointer dereference to test validity.
5. Inspect `hue ir PROJECT --cranelift --release` for retained guards,
   allocations and calls. Exercise C and Cranelift with equivalent inputs.
   Report checking, emission, linking and execution separately per target.

## Compiler changes

Use `cargo fmt --all -- --check`, targeted `cargo test --locked --test NAME`,
`cargo test --locked --no-fail-fast` and `cargo clippy --locked --all-targets`.
For packaged Windows tests set `HUE_TEST_PORTABLE_CLI` to the checkout CLI
with its native tools available, and run the relevant suite with
`-- --include-ignored`. Check std examples via `hue doc std/src/lib.hue --test`.
For [installed cache](docs/BUILD_CACHE.md) tests, isolate the child process
profile and run `cargo test --locked --test shared_cache -- --include-ignored`.
Compare two projects, a clean build and an edit. Keep installed std separate
from disposable objects and proof snapshots.
   For syntax reuse compare the full diagnostics and audit after relocation,
   target changes, policy changes and dependency edits. Run
   `python benchmarks/systems/syntax_cache.py path/to/release/hue` and
   include cache I/O in the syntax timings.
   Add `--calls` to exercise persisted typed bodies. Compare against a
   syntax-only compiler with `--baseline OLD --baseline-syntax`. Check
   `persistent_type_hits` and proof misses separately. Keep negative
   imported-contract, invariant, signature and policy tests in the run.
   Use `--patterns --baseline OLD --baseline-typed` for a comparison
   against the compiler before pattern persistence. Check
   `persistent_expansion_hits`, clean diagnostics and macro origins.
   Include cold publication costs and warm process times.
   For std proof reuse run `python benchmarks/systems/std_cache.py HUE
   --baseline OLD` against a build before package-relative keys.
   Check the changed caller independently. Compare clean and warm audit
   spans and require a wrong index to fail even after all std proofs hit.
   For proof publication run `python benchmarks/systems/proof_publication.py
   HUE --baseline OLD`. Compare cache and process times on first use,
   repeat, edit and undo. Preserve interleaved writer, exact budget,
   corruption and prune tests.
For format 2 packages keep the compiler, manifest and versioned std
from one build. Compare `hue --version --json` with `hue-portable.json`.
Run the [portable smoke test](docs/PORTABLE_WINDOWS.md#produce-a-release)
and the `shared_cache` upgrade test with a warm cache. Check that an
old std tree cannot satisfy a missing current entry.
For std storage, generics and native boundaries, run
`cargo test --locked --test std_stress -- --include-ignored --nocapture`.
See [workloads and fault injection](docs/STANDARD_LIBRARY.md#fast-paths-and-their-tests).
When changing dense storage, check all four native builds. Verify the
wrong-row and extra-store rejections. Keep the runtime fault in the caller.
Use [CopiedFrom](docs/CONTRACTS.md#slice-element-snapshots) for a generic
Copy result or changed cell and [WritesOnly](docs/CONTRACTS.md#slice-write-limits)
for a promise about untouched rows. Test aliases, offset views, restored
stores and warm callers. For [record methods](docs/CONTRACTS.md#initialized-record-fields),
check the entry and exit lengths separately. Test a retained slice across
truncate and refill. Run `cargo test --locked --test inline_write_limits --test slice_writes --test copy_snapshots
--test inline_prefix_cache` and `python benchmarks/systems/element_cost.py
PATH_TO_HUE.exe` for the Windows code comparison. For the Linux C path, follow the [inline buffer
target instructions](examples/inline_buffer/README.md).
Keep the [byte-move lowering](docs/NATIVE_BUILD.md#overlapping-byte-moves)
in sync with the reviewed std source. Check changed implementations against
the snapshot and C reference tests before updating the pinned digest.
For grammar edits sync and test in `editors/hue` with `npm run sync` and
`npm test`. Keep benchmark inputs and toolchain versions fixed. Record the
tested revision, measurements, explicit assumptions and open limits in
[systems status](docs/SYSTEMS.md). Keep commits scoped to tested changes.
