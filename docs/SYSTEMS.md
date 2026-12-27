# Hue systems development

## Checkpoint · Windows x86-64

Start from the most recent tested commit below. The intake measurements
describe the original compiler. Use [AGENTS.md](../AGENTS.md) for checks
and [the audit guide](VERIFICATION_AUDIT.md) for policy and fault injection.

| Work | Local revision | Evidence |
| --- | --- | --- |
| Baseline | `dd81cad` | Isolated source snapshot and CRLF-independent negative tests |
| A · Buffer | `20f7d78`, `683359d` | [Record invariants](RECORD_INVARIANTS.md), symbolic predicates, separate impls, concrete Copy specializations. The generated readers elide bounds checks in dev and release. |
| B · Component store | `20f7d78` | [Swap removal](../examples/component_store/) and invalid mappings for a two-entity model with one tracked sparse entry. No quantified sparse-map theorem. |
| C · Foreign memory | `a3bb55b`, `40c45cb`, `aeed65e` | [Readable extent](../examples/foreign_index/) and trusted scalar result. Fault injection traps when C returns 4. |
| Storage | `b441d70` | Prove handle ranges in arena, pool and scratch storage. On the manual storage example, five release Cranelift bodies had 9 fewer conditional branches combined. Generation and occupancy checks remain. |
| D · Hosted CLI | `85ca882` | [Manifest parsing and reporting](../examples/systems_cli/) exercised on both backends including invalid and oversize files. |
| E · Window | `c89991b` | [Win32](../examples/window_events/) real client resizes to 320×333 and 777×333, app title feedback and targeted Escape exit on both backends. No Cocoa, Wayland or X11 execution. |
| F · Core | `aca67a3` | [Firmware evidence](FREESTANDING_EVIDENCE.md). C via Clang and LLD, linked 407 bytes for x86_64-qemu. No boot test. |
| G · Policy | `63c2244`, `bca05f3`, `bdd7c47` | Explicit terminating checks, trust rejection and reviewed dependency comparison. Audit includes inactive sites and unavailable foreign contracts. |
| G · Local premises | `650ff11` | Require a nonblank reason. Reject known contradictions, preserve conditional status across callers, and trap on injected bad input only with test instrumentation. |
| H · Costs | `50dab58` | [Matched measurements](../benchmarks/systems/REPORT.md) and replayable script, using identical std inputs for both compilers. |

The matched `bca05f3` runs had 304/304 warm proof hits, median cold
verification 56.79–59.85 ms and warm verification 0.51–0.54 ms. The
sampled working set was 36.72–37.60 MiB. These are lower bounds on peak
memory. The 54,784-byte dev executable and 458-byte object matched intake.
Fresh and warm build wall times were 222.50 and 172.15 ms respectively.
The representative program explicitly assumes allocation success. No speed
claim follows from these noisy runs.

### Validation through local scalar trust

* `cargo test --locked --no-fail-fast -j 4` passed 891 with 97 ignored.
  The subsequent review changed the shared-prefix lowering, lint and library
  export checks to use the same independence predicate. The focused rerun
  including native, proof, cache, std and window tests passed 122/122,
  including opt-in cases. Counts overlap with the full run.
* Point `HUE_TEST_PORTABLE_CLI` at a staging directory containing this
  checkout's hue.exe, std, the package's hue-portable.json and its libexec.
  The first opt-in run without the package marker had four C header parser
  launch failures. All four passed using packaged Clang. The installed
  compiler was unchanged.
* Buffer, record and component examples exited 0 on both backends in both
  profiles, 12/12. The std documentation suite had 24 verified, 5 expected
  failures, 3 conditional and 0 rejected. Editor tests checked 675 keyword
  occurrences across 46 std files. Formatting passed. Clippy completed with
  the same 368 warning messages and 152 distinct signatures as intake.
  Strict lint with `-D warnings` still fails.

### Audit inventory

Each row is a separate `hue verify PATH --audit --json` run. Replaying
each output as its own reviewed baseline succeeded. Counts include active
std dependencies and overlap between rows. Sites can represent a declaration,
a call and a module separately. Obligations inherit the function's status.

| Entry | Independent functions | Conditional functions | Active trust sites | Independent obligations | Conditional obligations |
| --- | ---: | ---: | ---: | ---: | ---: |
| examples/generic_buffer | 5 | 0 | 0 | 34 | 0 |
| examples/record_invariants | 4 | 0 | 0 | 15 | 0 |
| examples/component_store | 3 | 0 | 0 | 50 | 0 |
| examples/manual_storage | 21 | 0 | 0 | 173 | 0 |
| examples/core_freestanding | 6 | 0 | 0 | 23 | 0 |
| examples/foreign_index | 1 | 2 | 3 | 3 | 8 |
| examples/systems_cli | 12 | 9 | 14 | 140 | 58 |
| examples/window_events | 3 | 5 | 11 | 0 | 9 |
| std/src/lib.hue | 223 | 80 | 101 | 953 | 130 |

At this checkpoint unchecked operations were unsupported. All nine had
zero inactive trust sites, missing contracts and explicit
terminating checks. Ordinary error branches are outside that count. None
of the examples uses a local trust directive. The documented C contracts
and allocation decisions remain subject to review. Test-only scalar
premises and failing checks live in regression fixtures.

### Remaining work

1. Keep auditing assumption propagation, cache invalidation and native
   erasure. Expand policy granularity and make individual obligations
   traceable to the premises they use. The current graph is per function.
2. Extend initialized-prefix proofs to generic storage without conflating
   capacity and initialized length. Establish arena identity and generation
   across handles. Grow the dense/sparse example beyond the fixed pair.
3. Recheck reachability and costs as services expand. Add platform services
   in usable slices, including text, networking, concurrency, graphics
   surfaces, input and DPI. Validate other hosts on their own hardware.
4. Measure incremental edits to real application dependencies, runtime
   workloads and peak memory. Retain paired source and artifact evidence.
   The benchmark above measures clean and no-change builds and process
   startup. It does not model engine throughput.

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
