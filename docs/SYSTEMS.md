# Hue systems development

## Starting point

Local main at `23d240d`, 2026-12-26. Clean tree, one local commit ahead of
origin. Windows x86-64, rustc 1.100.1. No repository AGENTS.md at intake.
Use a checkout-built compiler with the 20261202 LLVM-MinGW tools from the
portable package. Keep compiler and std sources together.

* [Frontend](ARCHITECTURE.md) resolves project modules and macros, checks
  traits and types, folds staged expressions and verifies typed CFGs callee
  first. [Contracts](CONTRACTS.md) already support symbolic predicates,
  spec functions, checked lemmas, quantifiers, local assertions, loop
  invariants and explicit recoverable runtime requirements.
* [Verification](VERIFICATION.md) tracks symbolic order, initialized storage,
  owner moves, view extents, write footprints and selected identity, lifetime
  and disjointness constraints. Allocation success and foreign code can make
  outcomes conditional. No record invariant on this revision. No general
  theorem about arbitrary addresses, races, async or compiler soundness.
* [Core and std](STANDARD_LIBRARY.md) include explicit fallible growth,
  slots, pools, maps, strings, iterators, binary and file I/O. Concrete records,
  Copy-generic functions and parameterized enums have different support.
  Inspect each before extending generics. Heap providers and hosted effects
  are separate from freestanding core.
* [Projects](PACKAGES.md) use hue.toml, local dependencies and locks.
  [Native builds](NATIVE_BUILD.md) optimize reached IR for Cranelift
  (default x86-64 Windows/Linux) or C. Firmware and APE use C. Distinguish
  verification, object generation, linking and execution in each report.
  Existing regression suites cover reference models, invalid programs,
  caches, libraries and optional native integration.

### Intake measurements

* `cargo test --locked --no-fail-fast -j 3` on a separate Windows
  `git archive 23d240d` extraction, test debug info and incremental off,
  produced 848 passes, 5 failures and 93 ignored. All five failures came
  from LF-only source substitutions on CRLF fixtures, before the intended
  verifier checks. Matching the statements independently of newlines
  restored the negative probes. Both affected suites passed 10/10 on that
  extraction with only the test fixes. A concurrent checkout run also hit
  a Windows executable lock on hash_map and included a work-in-progress
  new test, so it is excluded from the counts.
* Debug CLI, `verify examples/representative --assume-allocation-success
  --timings --json --repeat 11`, with and without `--clean`. The original
  workload was conditional. All eleven clean passes had 304 misses each.
  Median verify phase 78.71 ms. Ten warm passes hit all 304 reports each,
  median 0.52 ms. Other builds were active. Repeat matched inputs before
  drawing performance conclusions.
* Cranelift dev `examples/native_proofs` linked a 54,784 byte Win64
  executable, 458 byte object and 3 reached functions. Exit code 0.

## Dependency order and exit evidence

1. Establish a scalar record invariant. Compare with explicit req/ens.
   Reject bad constructors, writes, escaping intermediate states, malformed
   predicates and stale proofs. Inspect erased IR and run both backends.
2. Compose nested records, checked predicates and generic storage. Exercise
   Buffer and dense/sparse updates with negative mapping and initialization
   tests. Track the difference between scalar bounds and initialized memory.
3. Inventory existing assumptions. Require reasons and precise dependencies
   for new premises, narrow unchecked operations and opt-in runtime checks.
   Add policy diffs, test instrumentation and false-premise regressions.
4. Stress explicit allocation, failure, cleanup, alignment, lifetimes,
   disjointness and representation. Move tested storage patterns into std.
5. Gate reachable services by target. Build and test freestanding core and a
   native file-processing CLI. Verify capability failures and inspect imports.
6. Exercise native window events, resizing and input behind a platform API.
   Add other backends only with real toolchain and execution evidence.
7. Expand system services, text, networking and concurrency in useful slices.
   Track clean, edit, proof, memory, binary size and runtime deltas throughout.
   Keep exports and callbacks reachable. Compare equivalent outcomes.

For each step, publish the tested revision, commands, scope, trust sites,
counterexamples and unresolved work here or in a linked evidence note.
Run focused tests before full regression, formatting and lint. Keep changes
in local commits. Preserve previous results when recording a new baseline.
