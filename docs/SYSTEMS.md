# Hue systems development

## Checkpoint · Windows x86-64

Start from the most recent tested commit below. The intake measurements
describe the original compiler. Use [AGENTS.md](../AGENTS.md) for checks
and [the audit guide](VERIFICATION_AUDIT.md) for policy and fault injection.

| Work | Local revision | Evidence |
| --- | --- | --- |
| Baseline | `dd81cad` | Isolated source snapshot and CRLF-independent negative tests |
| A · Buffer | `20f7d78`, `683359d` | [Record invariants](RECORD_INVARIANTS.md), symbolic predicates, separate impls, concrete Copy specializations. The generated readers elide bounds checks in dev and release. |
| A · Uninitialized tail | `b2d1e8b`, `8594380` | [Inline prefixes](RECORD_INVARIANTS.md#initialized-inline-prefixes) track physical and live lengths separately. Keep construction out of staged scalar frames. |
| B · Dense rows | `7532331` | [Generic swap removal](../examples/inline_buffer/) and a [snapshot comparison](../tests/fixtures/std_stress_dense.hue). Test all 36 valid index and length pairs for eight slots. |
| B · Element values | `005ae3f` | [Prove entry-value relationships](CONTRACTS.md#slice-element-snapshots) for get, copy, swap and dense removal. [Matched executable comparisons](../benchmarks/systems/REPORT.md#element-contracts) across both backends. |
| B · Untouched rows | `1a66504` | [Slice write limits](CONTRACTS.md#slice-write-limits) restrict each store, including temporary writes. [Three-way code comparison](../benchmarks/systems/REPORT.md#slice-write-limits) for the generic helpers. |
| A/B · Buffer methods | `04fc0d3`, `214ceea` | [Record field contracts](CONTRACTS.md#initialized-record-fields) preserve old rows through generic calls. [Mixed workload](../tests/fixtures/std_stress_dense_mixed.hue) covers all 4,096 four-step removal schedules on eight slots. |
| B · Component store | `20f7d78` | [Swap removal](../examples/component_store/) and invalid mappings for a two-entity model with one tracked sparse entry. No quantified sparse-map theorem. |
| B · Paired columns | `ee502ea` | [Two initialized buffers](../examples/paired_store/), independent write limits, conditional last-row copies and a verified remap of one sparse coordinate. |
| B · Generational lookup | `a3a6ad3` | [Sparse store](../examples/sparse_store/) with eight sparse entries, four live rows, checked matching in both directions and swap removal. [Model and fault tests](STANDARD_LIBRARY.md#fast-paths-and-their-tests). |
| B · Sparse removal | `0957921` | [Entry key fields](CONTRACTS.md#entry-fields-as-slot-indices) restrict sparse writes. Preserve an unrelated row, component and inverse slot across removal. |
| B · Key removal | `590516b`, `0feccc2`, `74d4f9c` | [Observer proofs](CONTRACTS.md#preserving-a-key-across-removal) for stationary and moving keys, including the tail's exact destination and same-slot stale refusal. |
| B · Public refusal | `f9974bf` | [Caller proof](CONTRACTS.md#observing-a-refused-update) of unchanged inverse, dense key and component on refusal, with separate length facts for success. |
| B · Public stationary rows | `801234e` | [Preserve a live non-tail key](CONTRACTS.md#observing-a-stationary-key-after-success) and the original generic component across public removal. |
| B · Public relocation | `971eb37` | [One generic caller](../tests/fixtures/sparse_survivor_generic.hue) verifies the original key and component through the repaired inverse on success or refusal. |
| B � Unrelated keys | `a98a005` | [Any distinct request](CONTRACTS.md#preserving-any-unrelated-live-association) preserves the observed association even with a malformed requested inverse. |
| B � Sparse insertion | `be6db97` | [Keep a live row](CONTRACTS.md#preserving-a-live-row-across-insertion) across successful and refused insertion at a different slot. |
| B � Occupied slots | `f6eb962` | [Any insertion request](CONTRACTS.md#rejecting-an-occupied-insertion) preserves a live key and component at its original row. |
| B � Generation reuse | `b118bf6` | [Checked generation successor](CONTRACTS.md#guarded-integer-postconditions), exhaustion and stale-handle checks across 256 schedules. |
| B � Optional arithmetic | `6290c76` | [Present results](CONTRACTS.md#exact-arithmetic-in-a-present-option) prove exact generation increments at the caller. |
| B � Stored generations | `d4a47be` | [Advance one counter](CONTRACTS.md#advancing-a-stored-generation) after removal and reject stale requests against that table. |
| B � Replay refusal | `097f0cf` | [Prove a second request fails](../tests/fixtures/sparse_replay.hue) and the counter remains at the issued generation. |
| B � Store issuance | `1cc9342` | [Issue keys from the store](../examples/sparse_store/issue.hue) and keep generation history across removal. |
| H · Installed cache | `b310c10`, `1ef8778`, `3c2cd5a` | [Per-user proof and native reuse](BUILD_CACHE.md) and a versioned std snapshot in the Windows distribution. |
| C · Foreign memory | `a3bb55b`, `40c45cb`, `aeed65e` | [Readable extent](../examples/foreign_index/) and trusted scalar result. Fault injection traps when C returns 4. |
| C · Native result bounds | `e072f6b` | [Instrumented codec checks](VERIFICATION_AUDIT.md) compare scalar results against inputs and slice lengths. DEFLATE tests cover every one-byte suffix and all 512 short output budgets. Five conditional sites remain. |
| Storage | `b441d70` | Prove handle ranges in arena, pool and scratch storage. On the manual storage example, five release Cranelift bodies had 9 fewer conditional branches combined. Generation and occupancy checks remain. |
| D · Hosted CLI | `85ca882` | [Manifest parsing and reporting](../examples/systems_cli/) exercised on both backends including invalid and oversize files. |
| E · Window | `c89991b` | [Win32](../examples/window_events/) real client resizes to 320×333 and 777×333, app title feedback and targeted Escape exit on both backends. No Cocoa, Wayland or X11 execution. |
| F · Core | `aca67a3` | [Firmware evidence](FREESTANDING_EVIDENCE.md). C via Clang and LLD, linked 407 bytes for x86_64-qemu. No boot test. |
| G · Policy | `63c2244`, `bca05f3`, `bdd7c47` | Explicit terminating checks, trust rejection and reviewed dependency comparison. Audit includes inactive sites and unavailable foreign contracts. |
| G · Local premises | `650ff11` | Require a nonblank reason. Reject known contradictions, preserve conditional status across callers, and trap on injected bad input only with test instrumentation. |
| A · Optional records | `e464bfd` | Prove both possible payloads in a tracked record fallback. Keep only the common nominal invariant. |
| G · Unchecked reads | `942107c` | [One fixed-array bounds opt-out](SPEC.md#one-unchecked-fixed-array-read). No new proof fact. Callers become unverified. CI can deny even inactive sites or reject widening. |
| H · Costs | `50dab58` | [Matched measurements](../benchmarks/systems/REPORT.md) and replayable script, using identical std inputs for both compilers. |
| H · Erasure | `c989b67` | Matched proof, local trust and unchecked array reads had byte-identical PE code within each backend and profile. Explicit check retained a branch and trap in Cranelift. |
| G · Stress and fault tests | `26d7ed3`, `1b236e2`, `3ae23a8` | [Runtime models and negative controls](STANDARD_LIBRARY.md#fast-paths-and-their-tests), concurrent fixture isolation and whole-library policy. |
| Storage · Range copies | `e3f9568` | [Forward and reverse induction](SYMBOLIC_LOOPS.md#moving-initialized-ranges) for checked windows. Generic disjoint and overlapping copies in std. |
| H · Native moves | `b90864e`, `6a4f78d` | [C differential and timings](../benchmarks/systems/REPORT.md#overlapping-byte-moves). Use host memmove for the verified stock byte implementation in Cranelift release. |
| I · Native SDKs | `7512888`, `3754709`, `346d77d` | [External toolchains](EXTERNAL_TARGETS.md), generated C and C++ declarations and [mock SDK](../examples/vendor_sdk/). Win64 PE and Linux SysV ELF64 executables. |

The matched `bca05f3` runs had 304/304 warm proof hits, median cold
verification 56.79–59.85 ms and warm verification 0.51–0.54 ms. The
sampled working set was 36.72–37.60 MiB. These are lower bounds on peak
memory. The 54,784-byte dev executable and 458-byte object matched intake.
Fresh and warm build wall times were 222.50 and 172.15 ms respectively.
The representative program explicitly assumes allocation success. No speed
claim follows from these noisy runs.

### Store-owned generation history - 2026-12-27

Local revision `1cc9342`.

* The [store](../examples/sparse_store/) pairs each sparse entry with
  an inline u64 minimum generation. Direct insert may skip ahead.
  A successful insert raises the minimum to the offered generation plus
  one. This admits u32 zero and represents exhaustion without wrap.
  The new `spawn` method chooses from that same history. Stale direct
  insertion into a vacant slot fails. No external counter is required.
* The [generic proof](../tests/fixtures/sparse_history.hue) keeps any
  counter across public removal, including the victim and moved tail.
  Direct insertion preserves a different counter. Missing separation
  and an injected reset fail clean and warm verification. Strict audits
  proved 282 obligations for this caller, 358 for the example, 335 for
  the issuance model and 402 for reuse. No new trust, unchecked sites
  or terminating checks. Occupancy, range, age and exhaustion are
  deliberate runtime decisions.
* Windows x64 C and Cranelift ran all eight terminal retirement cases
  and 256 reuse schedules. Rollback and premature exhaustion faults
  exited 96 and 103. A broken occupancy guard now fails at 73 because
  history rejects the duplicate before the newer key corrupts the mapping.
  [Matched benchmarks](../benchmarks/systems/REPORT.md#store-owned-generation-history)
  show 96 more code bytes per backend for the occupied-slot driver.
  Six comparisons matched their assertion-erased controls.
* Full suite passed 1,109 with 114 ignored. All eight std stress tests
  passed including native controls. Formatting, diff checks and Clippy
  passed with existing lint warnings.
* Next, propagate indexed writes through `spawn` so its caller can
  prove preservation of unrelated counters as for direct insert. A
  package writer can still reset storage. A key from another store
  with the same slot and generation remains indistinguishable.

### Replay refusal across calls - 2026-12-27

Local revisions `097f0cf` and `ba21a36`.

* [Guarded slice updates](CONTRACTS.md#advancing-a-stored-generation)
  prove the successful store, mismatch on replay and preserved generation
  at the caller. Keep the write footprint even when success is impossible.
  Reject intervening alias writes, shifted windows, unrelated guards and
  a refusing helper that overwrites the counter. Removing each required
  guarantee invalidates the cached caller and agrees with a clean audit.
* Strict clean verification proved 44 obligations in the symbolic caller,
  394 in the sparse example and 367 in the reuse driver. Zero conditional
  sites, unchecked sites or terminating checks. No new trust. Whole std
  remains conditional with 1,110 proved obligations, 108 conditional sites
  and zero unchecked or terminating checks.
* Windows x64 C and Cranelift ran all 256 schedules. Removing three
  assertions left [release code](../benchmarks/systems/REPORT.md#replay-across-mutable-slice-calls)
  identical within each backend. Matched debug compiler verification of
  the unchanged example measured 34.52 vs 34.73 ms. Paired freestanding
  images linked at 348 bytes each and matched. QEMU unavailable.
* Fixed a fixture timestamp collision in growth verification. Four
  16-thread reruns passed. Full rerun passed 1,106 with 114 ignored.
  Overlapping focused runs passed 145 and 14. Formatting and diff checks
  passed. All-target Clippy completed with existing warnings.
* Next, bind generation history to the store API. The current proof
  needs the same table without rollback. It cannot prevent replacement
  with another table or a forged key. Symbolic indices with nonzero
  offsets may lose their absolute cell identity.

### Stored sparse generation counters - 2026-12-27

Local revisions `d4a47be` and `2f29908`.

* [advance_generation](../std/src/collections/sparse.hue) proves 29
  obligations. Only an exact match below the u32 maximum may succeed.
  The new value equals the returned successor. Failure preserves the
  entry value. Callers can prove that any distinct cell is unchanged.
  The [example](../examples/sparse_store/) previews a candidate, removes
  the old key, advances once and tries the retired generation again.
* Strict audits proved 387 example, 360 reuse and 66 offset-driver
  obligations with zero conditional sites, unchecked sites or terminating
  checks. Whole std proved 1,110 obligations with 108 conditional sites,
  no local assumptions, unchecked sites or terminating checks. No new
  trust. Mismatch and exhaustion are explicit runtime decisions.
* Windows x64 C and Cranelift passed dev and release. Check 128 offset
  trials plus exhaustion and 256 four-step reuse schedules. Release
  faults exited 85, 87 and 88 as expected on both backends.
  [Matched release code](../benchmarks/systems/REPORT.md#stored-sparse-generation-counters)
  with and without the caller assertion measured 4,166 C and 4,742
  Cranelift bytes. Freestanding linked at 736 bytes. No QEMU boot.
* Fixed a same-timestamp bundle fixture collision and reproduced the
  condition with a deterministic regression. All 15 bundle tests passed
  with 16 threads. Full rerun passed 1,101 with 114 ignored. Overlapping
  focused runs passed 134 and 80, the latter with the updated example.
  A subsequent slice suite passed 14 including the new alias regression.
  Doc tests verified 32 examples with 5 expected failures and 3 conditional.
  Formatting and diff checks passed. Clippy passed with existing warnings.
* Next, carry guarded mutable slice values through calls to prove replay
  refusal in a caller. Check delayed option inspection after an alias
  write, changed indices and stale cached summaries. Replay is currently
  tested dynamically. The caller must retain the issuing table, serialize
  access, retire the key before advancement and avoid counter rollback.

### Exact arithmetic through optional results - 2026-12-27

Local revision `6290c76`.

* Carry a checked payload equality through copies of an option. Activate
  it only on presence using the original argument values. Reject absent,
  unrelated and stale evidence. Two dynamic operands still need a separate
  range proof. No change to the [unrelated-key theorem](CONTRACTS.md#preserving-any-unrelated-live-association).
* Strict clean audits proved 350 sparse example, 24 generation boundary
  and 319 reuse obligations, with zero conditional sites, unchecked sites
  or terminating checks. Whole std remains conditional with 1,081 proved
  obligations, 108 conditional sites, zero unchecked and zero terminating
  checks. No new trust. Editing the helper from +1 to +2 invalidated both
  affected proofs and retained one unrelated hit. Clean verification
  agreed on rejection.
* Windows x64 C and Cranelift passed dev and release boundary and reuse
  runs. Faults exited 81 and 83. Release code bytes matched after erasing
  both assertions. [Matched measurements](../benchmarks/systems/REPORT.md#exact-optional-arithmetic-at-the-caller)
  gave 6.20 vs 6.21 ms median verification. Freestanding linked at 348
  bytes. QEMU unavailable for execution.
* Full suite passed 1,100 with 114 ignored. Focused run including ignored
  cases passed 137. Formatting and diff checks passed. All-target Clippy
  completed with existing warnings.
* Next, tie advancement to a caller-owned slot counter and reject stale
  requests without changing the table. The current arithmetic proof
  cannot establish which store issued a key or prevent caller replay.

### Checked sparse generation successor - 2026-12-27

Local revision `b118bf6`.

* [next_generation](../std/src/collections/sparse.hue) proves a strict
  one-step increase or None at the u32 maximum. It uses the same typed
  arithmetic identities under guarded equalities as top-level guarantees.
  Reject overflow, early exhaustion, repeats, wraparound and stale operands
  after mutation. The caller supplies the last issued counter for the
  correct slot and retires exhausted slots. An arbitrary stale or forged
  input can still reissue an old key.
* Windows x64 C and Cranelift ran the first and last 256 increments and
  exhaustion in dev and release. The two faulty native controls reported
  exits 81 and 83. The [reuse model](../tests/fixtures/std_stress_sparse_store.hue)
  checks every earlier generation after each step in 256 four-step
  schedules. The [freestanding image](FREESTANDING_EVIDENCE.md#sparse-generation-boundary-program)
  linked at 348 bytes. No QEMU boot.
* Full suite passed 1,098 with 114 ignored. The overlapping focused run
  passed 135. Formatting and diff checks passed and all-target Clippy
  completed with existing warnings. Std documentation verified 31 with
  five expected failures and three conditional examples.
* Strict audits proved 22 obligations in the generation driver, 317 in
  the reuse model and 350 in the example. No trust, unchecked operations
  or terminating checks in those programs. The std audit increased from
  1,073 to 1,081 proven obligations with 108 existing conditional sites,
  zero unchecked sites and zero terminating checks. Both sparse helpers
  had no transitive trust dependencies.
* [Release comparison](../benchmarks/systems/REPORT.md#sparse-generation-boundaries)
  found identical code after removing the observer assertion. Without
  the helper contract Cranelift retained two more branches. Same-input
  median clean verification was 12.51 vs 12.67 ms during concurrent builds.
* Next transfer exact checked arithmetic through a proven present option.
  The helper proves the exact step. A symbolic caller currently recovers
  strict increase but can lose the equation `issued == last + 1`. Retain
  evaluated argument identities across copies and compaction, require the
  correct outcome and reject changed operands. Table identity and
  authoritative per-slot counters remain separate obligations.

### Occupied slots at public insertion - 2026-12-27

Local revision `f6eb962`.

* An [arbitrary insertion](../tests/fixtures/sparse_any_insert_generic.hue)
  preserves the observed inverse, key and Copy component. Same-slot
  requests for any generation must return false. A live inverse suffices
  to prove occupancy. No runtime observer argument or speculative read.
* Require vacancy before every first parameter write and rule out
  success without a write. The warm caller rejects a changed occupancy
  guard with identical indexed effects, a different selector, a write
  on refusal, an early success or a stale alias observation.
* Strict audits proved 279 obligations for the occupied slot, 278 for
  any request and 312 for the executable. No conditional sites, unchecked
  operations or deliberate terminating checks. Existing runtime occupancy
  guards remain. Windows x64 full suite passed 1,096 with 114 ignored.
  Overlapping runs passed 38 prefix-cache and 116 focused tests. The
  native duplicate fault produced exit 72 at the next lookup, earlier
  than the expected final length failure. The rerun checks that first
  failure on C and Cranelift. Std docs verified 30, five expected
  failures and three conditional examples. Formatting and diff checks
  passed. Clippy completed with existing warnings.
* [Release comparisons](../benchmarks/systems/REPORT.md#occupied-slots-at-public-insertion)
  passed 120 occupied requests per backend with identical code bytes
  after erasing the four additional assertions. Median clean verification
  on the same sparse example measured 11.61 vs 11.92 ms under load.
* Next prove generation advancement and terminal refusal, test reuse
  across schedules and retain explicit caller responsibility for the
  issuing table and last generation.

### Sparse insertion - 2026-12-27

Local revision `be6db97`.

* A public [generic caller](../tests/fixtures/sparse_insert_generic.hue)
  preserves the inverse, full key and original Copy component across an
  insert at a different slot. Full stores, invalid requested slots and
  occupied slots remain legal inputs. Each boolean update must account
  for every write, including stores before returning false. The separate
  occupied-slot proof specializes the original method body with a test
  witness. Public callers still need slot separation.
* The previous compiler lost the inverse even with both new length
  guarantees. Strict audits proved 274 generic and 305 executable
  obligations. No conditional sites, unchecked operations or terminating
  checks in those proofs. Existing insertion guards and std trust
  boundaries remain unchanged. The native corrupted full-store control
  exited 66. Changing a backing offset by one invalidated the warm caller.
* Windows x64 full suite passed 1,092 with 114 ignored. The overlapping
  focused suite passed 112 including native tests. All 35 prefix-cache
  tests passed separately including the final occupied-slot proof.
  Formatting and diff checks passed. All-target Clippy completed with
  existing warnings. Std docs verified 30 with five expected failures
  and three conditional examples.
* [Release measurements](../benchmarks/systems/REPORT.md#sparse-insertion-across-a-public-call)
  cover 160 requests over 40 trials on C and Cranelift. Three extra
  assertions left executable code unchanged. With the updated contracts
  on both compilers, median verification was 10.51 vs 10.64 ms under load.
* Next expose occupied-slot rejection at public calls without adding a
  runtime witness. Generation issuance, retirement before wraparound and
  proof across repeated reuse remain open. No global map theorem.

### Any distinct removal request - 2026-12-27

Local revisions `a98a005` and `4ff9808`.

* The [generic proof](../tests/fixtures/sparse_unrelated_generic.hue)
  assumes one live association and a different slot or generation.
  The exit inverse selects the same full key and original Copy component.
  Only a moved tail can change rows. No validity requirement on the
  requested mapping or runtime change to the public API.
* Check full key equality and live bounds on every successful delegation.
  A contradiction proves refusal. Write-free refusal preserves entry
  state. Equality alone never proves success. Changing only the lookup
  generation invalidates the caller despite identical write and copy
  effects. The native fault exits 32. A wrong tail value exits 45.
* Strict audits proved 319 obligations for the unrelated key, 275 for
  the stale generic case and 322 for the executable. Zero conditional
  sites, unchecked operations or terminating checks in these proofs.
  Existing lookup and tail guards remain. No change to std trust sites.
* The initial run exposed two file tests sharing a same-tick workspace.
  Isolated them and checked the second source survives the first cleanup.
  Windows x64 full rerun passed 1,088 with 114 ignored. Overlapping
  suites passed 108 focused including native tests, six file tests and
  31 prefix-cache tests including the final unrelated-key regression.
  Formatting and diff checks passed. All-target Clippy completed with
  existing warnings. Std docs verified 30 with five expected failures
  and three conditional examples.
* [Release comparisons](../benchmarks/systems/REPORT.md#definite-refusal-and-unrelated-keys)
  passed 40 stale, 56 stationary and 24 moving trials per backend on
  C and Cranelift. The extra observer assertions left code bytes unchanged.
  Clean verification of the same sparse example measured 5.90 vs 5.89 ms.
* Next prove insertion preserves existing associations. Generation
  freshness, whole-map validity, raw storage and concurrency remain open.

### Public moving-tail proof · 2026-12-27

Local revision `971eb37`.

* A single public `remove(key)` call now supports the stationary,
  moving and refused cases for an observed live key and a different
  slot selecting another in-range row. The requested generation need
  not match. The exit inverse selects the same full key and entry
  component, including opaque Copy payloads. No observer arguments
  were added to the public API.
* The verifier intersects checked helper copies and inverse repairs
  across delegated writes. A possible success without an update
  disables forwarding. Check each exit guard and activate the samples
  only for the corresponding option outcome. Losing a single helper
  clause invalidates the cached caller even with identical write limits.
* Windows x64 full suite passed 1,083 with 114 ignored. Overlapping
  runs passed 103 focused tests and 32 cache and native stress tests.
  After adding the combined theorem all 27 prefix cache tests passed.
  Std docs had 30 verified, five expected failures and three conditional
  examples. Formatting and diff checks passed. All-target Clippy
  completed with existing warnings.
* Strict audits proved 301 obligations for the moving executable, 308
  for the generic tail and 312 for the combined proof. The prior
  compiler rejected each at the new inverse. No new trust, unchecked
  operations or terminating checks. Existing std boundaries are unchanged.
  A helper that writes back the victim's component failed the caller
  proof and triggered exit 32 in the separate keyed model.
* [Release C and Cranelift](../benchmarks/systems/REPORT.md#moving-sparse-rows-at-a-public-call)
  passed 24 counted tail moves and 56 stationary trials each. The
  observer assertions left code unchanged within each backend. Median
  clean verification of the moving fixture was 8.66 ms under load.
* Next prove refusal at the public call when a stale request names
  the same slot as a live occupant. The existing caller proof preserves
  associations **given** refusal. Only the specialized method-body
  proof currently rules out success for that stale generation. No
  whole-map validity, raw storage or concurrency theorem is implied.

### Stationary survivors at the public call · 2026-12-27

Local revision `801234e`.

* A previously found live key in a different slot below the old tail
  retains its row, inverse, generation and component after successful
  `Store.remove(key)`. A [generic proof](../tests/fixtures/sparse_stationary_generic.hue)
  checks exact entry-value identity across both outcomes for any Copy
  component. No extra public argument, victim lookup or runtime guard.
* Export necessary conditions on indexed writes of the first delegated
  update. A second update can refer to the **new** tail and cannot use
  the old coordinate. Reject that corruption, weakened write limits,
  a stale inverse guard, missing separation and writes through aliases.
  Cache tests change the evidence with unchanged coarse field paths.
* The previous compiler rejected both caller proofs at the inverse.
  Clean strict audits passed 294 obligations for the executable observer
  and 283 for the generic one. Neither adds trust, unchecked operations
  or terminating checks. Existing std boundaries are unchanged.
* Windows x64 full rerun passed 1,078 with 114 ignored. Overlapping
  checks passed 98 including native memory and cache tests, 21 final
  prefix cache tests and six release-compiler std stress tests. The
  keyed model detected a corrupted new tail with exit 32 on both
  backends. Std docs had 30 verified, five expected failures and three
  conditional examples. Formatting and diff checks passed. All-target
  Clippy completed with existing warnings.
* [Windows x64 comparison](../benchmarks/systems/REPORT.md#stationary-sparse-rows-at-a-public-call)
  ran 56 counted trials per build against the all-survivors model.
  Release C and Cranelift each emitted identical code with and without
  the three preservation assertions. Median clean verification of the
  unchanged example was 11.61 ms before and 11.15 ms after, with higher
  process wall time under concurrent load.
* Next export the moving-tail guarantee. A cell that moves needs a
  checked copy to its new coordinate and an inverse repair on every
  successful path. The present exclusion proof cannot establish either
  fact for an overwritten row. Keep the method-body proofs, same-slot
  generation cases and public refusal tests as controls.

### Public sparse removal · 2026-12-27

Local revision `f9974bf`.

* Prove that any observed live association retains its inverse, dense
  key and component when public `Store.remove(key)` returns `None`.
  The caller can branch on a copy of that result. On success both
  lengths shrink. No extra argument or runtime lookup is required.
  The generic method-body proofs still cover stationary and moving
  survivors on success. Exporting that full success guarantee to
  arbitrary public callers remains open.
* A write reaching refusal revokes the cached caller proof even if the
  method signature, source length and written fields stay the same.
  Tests cover a stale-slot clobber, a same-value store through an alias,
  another call, a different option, a premature assertion and a read
  of the old component on success. Clean and cached failures agree.
* Windows x64 suite passed 1,074 with 114 ignored. An overlapping run
  passed 95 including native memory, shared cache and std stress tests.
  The final cache run passed 17 tests. All six std stress tests also
  passed with the release
  compiler including native C and Cranelift execution and exit 33 for
  the wrong component. Std documentation had 30 verified, five expected
  failures and three conditional examples. Formatting and diff checks
  passed. All-target Clippy completed with existing warnings.
* Clean audit proved 336 obligations in the example and 305 in the
  public observer with no trust, unchecked operations or terminating
  checks. The active std snapshot had 227 fully proven and 86 conditional
  functions with 108 conditional sites, zero unchecked operations and
  zero terminating checks. [Audit the active std entry](VERIFICATION_AUDIT.md)
  to avoid a zero-function report from a separate module index.
* [Release comparison](../benchmarks/systems/REPORT.md#sparse-refusal-at-a-public-call)
  found identical code with five extra assertions on both backends.
  The Cranelift observer retained two calls and two outcome branches,
  with no trap. Median clean verification of the new fixture was 5.80 ms.
* Next export the success proof for an observed stationary key before
  extending to a relocated tail. Require evidence separating the victim
  and the tail from each preserved coordinate. Keep the existing guard
  against a stale tail taking another live slot.

### Shared proof publication · 2026-12-27

Local revision `ebdd57a`.

* Skip the second shared lock and snapshot rebuild when the validated
  snapshot fits the budget and contains every candidate proof in full.
  Writers still reread the latest snapshot and publish atomically. The
  bounded encoder admits entries by actual size and preserves numeric
  checksum order. The verifier, proof format and emitted programs are
  unchanged. No new trust sites, unchecked operations or runtime checks.
* Windows x64 full suite passed 1,072 with 114 ignored. The overlapping
  focused run passed 60, including C and Cranelift stress tests. Five
  snapshot unit tests covered lock contention, pruning, interleaved
  writers, collisions, oversized entries and exact byte budgets. The
  [CLI test](../tests/shared_cache.rs) rebuilt the same snapshot after
  a budget reduction and recovery. Formatting and diff checks passed.
  All-target Clippy completed with existing warnings.
* [Eleven release pairs](../benchmarks/systems/REPORT.md#shared-proof-publication)
  with 1,025 unrelated proofs reduced median repeat cache time from
  15.14 to 6.35 ms and process time from 33.09 to 23.72 ms. Peak
  working set went from 10.30 to 9.86 MiB. With no unrelated proofs
  the repeat wall median rose from 19.56 to 19.87 ms. The read path
  still validates the full JSON snapshot. Other hosts remain unmeasured.
* Next bring the sparse key observer guarantee to callers of the public
  removal method. Preserve the existing ABI and the verified distinction
  between a stationary survivor, the moving tail and same-slot refusal.

### Shared std proof coordinates · 2026-12-27

Local revision `9d34232`.

* [Package-relative proof keys](BUILD_CACHE.md) let two processes share
  independently verified std functions when the application changes the
  file and function numbers. The existing proof snapshot, integrity check,
  budget and writer lock apply. Current call requirements, effects and
  audit policy still apply. No new trust, unchecked sites or runtime checks
  in Hue programs.
* [Regression tests](../tests/shared_cache.rs) compare complete clean and
  warm diagnostics, verification and audit reports. A new caller with an
  invalid index fails even with all nine array proofs reused. Switching to
  freestanding or changing allocation settings loses all nine hits. Editing
  one digit in an installed leaf requirement invalidates its wrapper.
  Introducing one test-only trust premise leaves all three reachable
  functions conditional on both runs, with zero std hits. Denial rejects it.
* The key covers the ordered loaded std package. An import changing that
  closure can cost every package hit. The compiler still resolves imports,
  checks types, normalizes copies of supported bodies, checks live callee
  summaries and verifies the application. Unsupported shapes use ordinary
  project fingerprints. This does not persist the in-memory std session.
* Full Windows x64 suite passed 1,069 with 114 ignored. The overlapping
  focused run passed 53 including C and Cranelift native stress and storage
  controls. The expanded target and trust cases passed separately and in
  the full run. Formatting and diff checks passed. All-target Clippy
  completed with existing warnings. No new execution evidence on other hosts.
* [Eleven release pairs](../benchmarks/systems/REPORT.md#shared-std-proof-coordinates)
  reused 9/9 and 21/21 std proofs across different callers. The mixed
  application's verification median went from 1.73 to 0.32 ms and wall
  from 25.05 to 24.60 ms. Its cold wall median rose from 28.46 to
  29.48 ms. Next measure the cost of shared snapshot publication and
  unchanged reads before broadening the package key.

### Pattern expansion and sparse observer replay · 2026-12-27

Local revision `1394017`.

* One-shot checks can reuse [pattern expansion text and origins](BUILD_CACHE.md)
  at 128 or more sites. The current resolver recompiles declarations,
  checks each invocation and parses the resulting expression. Portable
  std summaries were session-local here. No new Hue trust sites, unchecked
  operations or runtime checks. Keep the cache directory private.
* [Cross-process tests](../tests/shared_cache.rs) compare clean and warm
  reports after relocation, corrupt output, capture edits and declaration
  edits. A division by zero retains its invocation and definition in
  `HUE-M007`. Nested patterns reuse 300 sites.
* The sparse observer snapshots the unrelated component through a macro.
  Removing only the component write limit from `remove_at` preserves
  source coordinates and typed body hits. Hue rejects the old observer
  proof at `components.data[row] == previous` with `HUE-M009` both on
  the edit and with 129 restored expansions. The original theorem still
  requires a live, distinct observer outside the removed and tail rows.
  The moving tail has a separate proof.
* Clean and warm CLI audits matched on the original row and key fixtures.
  They proved 344 and 346 obligations respectively, with 14 and 18 warm
  proof hits, zero misses, no conditional obligations, no unchecked sites
  and no terminating checks. Both runs denied trust and unchecked code.
* Windows x64 full rerun passed 1,067 with 114 ignored and zero failures.
  Overlapping focused runs passed 86 frontend, cache, observer and byte I/O
  tests, six std stress tests including C and Cranelift, and three storage
  elision tests including the native model. The first run exposed two
  same-tick byte I/O fixtures sharing a directory, fixed in `4787b8a`,
  and a Windows executable lock during an overlapping rebuild. Both
  targets passed on rerun. Formatting and diff checks passed. All-target
  Clippy completed with existing warnings.
* [Windows x64 release measurements](../benchmarks/systems/REPORT.md#persistent-pattern-expansions)
  show lower warm resolution times for the larger inputs. Cold publication
  cost more and wall time rose at 128 sites. Measure std reuse across
  independent applications before extending persistence further.

### Lowering small scopes · 2026-12-27

Local revision `09762e5`.

* After `0c12861`, keep up to six local binding IDs inline and promote
  to a name table on overflow. Preserve shadowing and emit cleanup in
  reverse order without a temporary list. Skip the predicate frame on
  small, distinct parameter lists without clauses. Foreign permission
  checks and duplicate parameter diagnostics still run.
* The frontend and two staging suites passed 35 tests. [Paired release
  timings](../benchmarks/systems/REPORT.md#lowering-small-scopes) show a
  lower type median for the large arithmetic control. Process and cold
  timings varied. No generated Hue code or verification rules changed.

### Persistent typed bodies · 2026-12-27

Local revision `0c12861`.

* Added [typed body reuse](BUILD_CACHE.md) for call-heavy modules.
  The current compiler resolves names and lowers signatures before
  admitting cached locals and control flow. It checks dependencies
  per body and recomputes effects. Verification and audit policy still
  run independently. No trust, unchecked operations or runtime checks
  were added to generated code.
* [Shared-cache regressions](../tests/shared_cache.rs) moved an expanded
  sparse-store fixture between projects. The four store methods and
  129 generated functions reused their bodies with 331 audited obligations.
  Weakening the paired length invariant invalidated the batch and yielded
  the same rejection as a clean check. Tightening a separate helper's
  requirement kept its caller well typed and rejected the old proof.
  Changing an imported layout invariant or return type invalidated the
  affected body while preserving 130 independent hits.
* On Windows x64, both C and Cranelift compiled the cached caller and
  returned 13 and 29 across a callee edit. Trust and unchecked denial,
  byte corruption and lock contention have separate replay controls.
  The typed cache remains host-local and requires a trusted directory.
  No other platform execution is claimed for this change.
* The full suite passed 1,062 with 114 ignored. The overlapping
  shared-cache run passed all 16 including native tests. Formatting
  and diff checks passed. All-target Clippy completed with existing warnings.
  [Matched release measurements](../benchmarks/systems/REPORT.md#persistent-typed-bodies)
  show faster warm type checking in the call-heavy cases and higher
  cold publication costs. Profile the large arithmetic control and cold
  writes before broadening reuse. Macro expansion was session-local here.

### Persistent parsed modules · 2026-12-27

Local revision `305ce33`.

* [Shared syntax storage](BUILD_CACHE.md) reuses a diagnostic-free parse
  across processes for files from 128 KiB through 1 MiB. The compiler
  rebinds imports and checks current contracts and policy. No annotation,
  proof rule, runtime check or generated program stack setting changed.
  The Windows MSVC compiler reserves 32 MiB for its own main stack.
  A 30-term addition had overflowed even on a clean debug run. Both
  debug and release handled 255 terms clean, cold and warm after the fix.
* Windows x64 full suite passed 1,059 with 113 ignored. The overlapping
  shared-cache suite passed 12 including C and Cranelift. Tests covered
  the installed default, relocation, changed contracts and policy,
  stale spans, OS projection, malformed source, corrupt bytes and a busy
  lock. Formatting passed. All-target Clippy completed with existing
  warnings. Other hosts have no new execution evidence.
* [Measured syntax costs](../benchmarks/systems/REPORT.md#persistent-syntax)
  include I/O. Larger generated modules benefited on warm runs and
  cost more to publish. Current std files are below the threshold.
  Next measure typed-body reuse against fresh dependency resolution
  and the cost of decoding before persisting more compiler data.

### Same-slot refusal · 2026-12-27

Local revision `74d4f9c`.

* A live key can differ from the requested key in generation alone.
  The [new proof](CONTRACTS.md#preserving-a-key-across-removal) checks
  this case against the generic removal body without changing its ABI.
  A successful lookup would require different rows equal to one inverse
  entry. Discard that branch only on evidence of both equalities.
* The previous compiler rejected the added postcondition as unproven.
  The new proof fixture passed 230 audited obligations with zero trust,
  unchecked sites or terminating checks. The public example still passed
  331. The proof remains a test specialization, with no new universal
  caller guarantee. Matching generations, weakening the inverse to a bound,
  overwriting the key before lookup and clearing the slot on refusal
  each failed at the expected postcondition on warm and clean checks.
* Windows x64 C and Cranelift release runs checked the live occupant
  immediately after all 40 stale requests. Both returned 0, caught the
  weak tail check at 31 and detected either component fault at 32.
  Four overlapping suites passed 46 tests including the native matrix.
  The sparse documentation example, formatting and all-target Clippy
  passed with existing lint warnings.
* Full Windows regression run passed 1,055 with 113 ignored and no
  failures. On the unchanged sparse example, eleven alternating fresh
  process pairs measured median clean verification at 42.84 ms before
  and 47.86 ms after. With `--clean --repeat 21` in one process per
  debug compiler the medians were 44.11 and 44.20 ms. Both used the
  same std snapshot and both deny flags. No speedup claim.

### Versioned Windows std · 2026-12-27

* [Format 2](PORTABLE_WINDOWS.md#checking-an-upgrade) binds the
  compiler version, build identity and std digest. The package writer
  stores one snapshot under its content ID. The resolver selects that
  directory on demand and refuses stale metadata. Legacy format 1 uses
  its original layout. Installed content stays separate from cache data.
* [Upgrade regressions](../tests/shared_cache.rs) first warm the proof
  cache. Changing any identity, hiding the selected version with an older
  entry still present, or changing the imported key type must prevent a
  stale success. Restoring the snapshot restores verification. The
  installer payload test also rejects changes to nested Hue sources,
  native C, the entry module and malformed directory IDs.
* The Windows x64 full suite passed 1,054 with 113 ignored. Six
  overlapping opt-in suites passed 76 tests, including
  both native backends, cache replay, trust policy and sparse removal.
  The previous and format 2 development compilers shared a fresh user
  profile. Each independently missed 12 proofs on its first sparse-store
  verification and reused all 12 on its next run. All four reports
  proved 331 obligations with both deny flags. Formatting passed.
  Clippy completed with existing warnings.
  The separate installer input test passed. The host has no Inno Setup
  compiler, so Setup, reinstall and uninstall remain untested here.
* Built the 82,568,390-byte Windows x64 ZIP using the pinned LLVM
  archive. SHA-256 `786e81275b27a2d566297b9f99746294b00af1c75806cc3cc6ad94895f0da10a`.
  Offline smoke passed for the quick start, locked packages, asset I/O,
  compression, callbacks, exports, Windows DLLs, both profiles, linker
  replacement and failure handling, bindgen and missing std. The release
  and development builds shared a std digest but missed each other's
  proofs. Substituting the development manifest into the extracted
  release failed at import. Restoring it recovered 12 warm hits.

### Automatic installed cache · 2026-12-27

* Extended `b310c10` with [per-user defaults](BUILD_CACHE.md) for installed
  compilers. No registry, profile or installer writes. Source builds using
  repository std keep their previous local behavior. Overrides and clean
  bypass still work.
* A staged Windows x64 CLI reused proofs in separate processes and
  Cranelift and bundled C objects across two project directories. Both
  backend tests ran cold, warm, clean and edited outputs with expected
  exits 7, 7, 7 and 8. The path tests cover host directory rules only.
  No macOS or Linux native execution for this change.
* Two isolated copies of `examples/sparse_store` built in release mode
  with the staged CLI and an empty temporary user profile. The first
  build had zero hits. The relocated build reused 12 proofs and its
  Cranelift object. A clean rebuild reused neither. All three 14,336-byte
  executables returned zero. Wall times were 1,494, 168 and 192 ms in
  one run alongside tests. These timings include process startup.
* Windows library tests passed 225 with two ignored. The five focused
  suites passed 69 including native cache tests, proof invalidation,
  sparse removal and audit policy. Formatting passed. Clippy completed
  with warnings in the library and CLI.

### Centralized build cache - 2026-12-27

* Opt-in `--shared-cache DIR` / `HUE_CACHE_DIR` shares independently
  verified function fingerprints and native objects between worktrees.
  Retains multiple source variants, uses bounded atomic snapshots, and
  preserves ordinary verification and trust gates. See [cache design](BUILD_CACHE.md).
* Windows x64 release `inline_buffer` initial single-machine measurements:
  cold wall 198.16 ms, warm 79.65/82.35 ms; 11/11 eligible warm proof hits,
  verifier 7.14 ms cold vs 0.063/0.085 ms warm. Cranelift machine code
  generation 12.47 ms cold vs zero warm. All three 10,240-byte outputs
  executed successfully; these are illustrative rather than a controlled
  cross-machine performance claim. A subsequent test using two separate
  copies of the same package while the regression suite was running also
  gave 11/11 relocated proof hits and native object hits on all three warm
  builds (wall times 192–309 ms versus 779 ms cold, not a controlled
  throughput benchmark). The shared snapshot held exactly 11 entries.
* Reproducible [three-pair relocated benchmark](../benchmarks/systems/shared_cache.py):
  median wall 133.96 to 95.20 ms, verification 7.45 to 0.095 ms,
  machine code generation 13.07 to 0 ms; all six executables exited 0
  and were 10,240 bytes. All three warm replicas hit 11/11 proofs.
* Final Windows checks: 1,050 full regression passes, 112 opt-in tests
  ignored, no failures; 35 focused passes including the two native shared
  cache tests, old proof/cache and header tests. Fixed an unrelated APE
  fixture timestamp collision with an atomic sequence. Formatting, diff
  checks and Clippy completed (existing warnings).
* At this checkpoint frontend caches were session-local. The native object cache is
  whole-object for Cranelift, per translation unit for bundled Windows C.

### Hosted wall clock and sleep — 2026-12-27

* `std::os::unix_millis()` provides optional UTC milliseconds since 1970,
  checks pre-epoch/overflow cases and does not promise monotonicity.
  `sleep_millis(u32)` blocks on the host, rejects the Windows infinite sentinel
  on every target, and returns immediately for zero. POSIX sleep resumes after
  an interrupted call. No allocation is required by these wrappers.
* The clock example now exercises all three APIs, and the C conversion
  harness checks max-value overflow, FILETIME epoch boundaries, zero and
  finite sleep, and explicit infinite-duration rejection. Windows release
  builds execute on C and Cranelift. The three focused suites passed 21/21;
  the clean std audit reports 227 proven functions, 86 conditional functions,
  108 trust sites and no unchecked reads. These counts include the four
  added trusted/wrapper functions, not independent proof of the operating
  system. POSIX and macOS execution remain unverified.
* Windows full locked regression: 1,047 passed, zero failed, 110 ignored.

### Hosted monotonic clock — 2026-12-27

* `std::os::monotonic_nanos()` returns an optional u64 timestamp from an
  unspecified monotonic origin. It allocates nothing. The Windows backend
  converts QueryPerformanceCounter ticks with checked integer arithmetic;
  the POSIX implementation uses CLOCK_MONOTONIC. Neither claims nanosecond
  accuracy or wall-clock time. Native behavior remains a conditional trust
  boundary, not a proof of host behavior.
* The [clock example](../examples/os_clock/) samples 64 times and runs on
  Windows x86-64 with C and Cranelift release builds. The C conversion
  fixture checks the maximum representable timestamp, overflow, fractional
  range and successful conversion. Compile-time capability tests check
  that an explicit freestanding, heap-allowed program cannot import the
  clock, and the existing portable core emits no clock C source.
* A clean whole-std audit with the added module reported 227 independent
  and 82 conditional functions, 104 conditional sites, and zero unchecked
  reads. The clock example is conditional, with no unchecked operations.
  POSIX and macOS runtime validation is pending.
* Windows full locked regression: 1,047 passed, 0 failed, 110 ignored.
  The focused opt-in clock, standard library and target capability suites
  passed all 21 tests, including the independently compiled C boundary harness.
  Rust formatting and diff checks passed.

### Removing by key — 2026-12-27

* Follow-up to `590516b` on `b310c10`. When the requested slot is in
  range, snapshot its candidate row symbolically. A successful removal
  moves an unrelated live tail to that exact row. Keep the original
  proofs for all requested slots, including out-of-range refusals.
  Weakening the snapshot equality to an upper bound or inverting the
  destination equality fails at the postcondition on clean and cached
  runs. Restoring the proof restores reuse. Ten Windows suites passed
  139 tests with one native matrix ignored. The sparse example passed
  331 obligations with both deny flags and no terminating checks.
  The keyed model also ran under Ubuntu 24.04 on WSL via Zig C in
  both profiles at the original checkpoint, with exits 0, 31 and 32.
* Public key removal checks the last row's inverse before moving it. A stale
  tail cannot overwrite an unrelated live association. The [keyed proof
  test](../tests/inline_prefix_cache.rs) checks stationary and moving-tail
  cases against the real method body with a symbolic observer. The public
  method still has no runtime observer parameter or universal exported theorem.
* The [native model](../tests/fixtures/std_stress_sparse_keyed.hue) checks all
  40 removal cases across four layouts, including refused stale keys, plus
  a colliding-tail control. The latest completed Windows regression logs
  record 1,046 passed, 108 ignored, and zero failures; the focused opt-in
  rerun passed 195. The preceding focused run failed one test, which passed
  on both subsequent runs. Counts overlap.
* Independently re-ran the latest compiled entry-field (14/14), prefix-cache
  (13/13), and keyed-model verification (1/1) tests on Windows. Both C and
  Cranelift release model executables returned zero; both detected a weakened
  inverse guard (31) and a corrupted survivor component (32). The matched
  [code comparison](../benchmarks/systems/REPORT.md#removing-by-key) reports
  byte-identical code with the annotations removed. No general ECS theorem
  or additional target runtime validation is implied.

### Removing a row by index · 2026-12-27

* `0957921` adds checked projections of Copy integer records at entry,
  write limits on slots selected by those projections and conditional
  transfer of the repaired cell. The generic `remove_at` proves 102
  obligations. The public key wrapper proves 45. The [separate caller](../tests/fixtures/std_stress_sparse_survival.hue)
  proves 68, including the surviving row after a branch. [Tests](../tests/entry_fields.rs)
  reject nine changes at the caller's failing assertions. Separate probes
  exercise offset views, incorrect field, owner, result, uninitialized
  position and stale proofs after weakening a method.
* All 60 combinations of length, victim, watched key and control flow
  execute per run. Of these, 28 remove a row and 32 skip it. Hiding
  another key on the last eligible case gives exit 23. The native
  stress suite passed on Windows x86-64 with 48 regular builds and
  nine control and fault pairs per release backend. The store and
  survival driver also passed in both Windows profiles on both
  backends and under Ubuntu 24.04 on WSL with Zig C. Linux dev and
  release sizes were 40,896 / 23,040 bytes for the store and 36,248 /
  25,296 for the driver. The Linux reuse and survival faults returned
  22 and 23. No Linux Cranelift or macOS run here.
* The [code comparison](../benchmarks/systems/REPORT.md#entry-key-write-limits)
  separates erasing proofs from changing the method boundary. Neither
  program relies on trust, unchecked reads or explicit terminating checks.
  Full and opt-in tests overlapped a subsequent edit to the DEFLATE
  fixture. The intermediate fixture exceeded its state budget. Use the
  integrated rerun for suite totals.

### Generational sparse storage · 2026-12-27

* `a3a6ad3` adds allocation-free [lookup](../std/src/collections/sparse.hue).
  Its 19 independent obligations cover a successful row and inverse
  coordinate. The [caller rule](CONTRACTS.md#successful-lookups) applies
  only after proving presence. Changed keys, sibling columns, offset
  slices, copied options, truncation, refills and alias writes have
  separate [regressions](../tests/lookup_witness.rs). Replacing the
  generation guard with a trusted comparison makes all four guarantees
  conditional and invalidates the previously verified caller.
* The [generic implementation](../examples/sparse_store/ops.hue)
  proves 29 obligations for insert, 17 for read and 56 for removal.
  Keep the checked append syntax and compute the old row before the
  pair. Equal entry lengths support the same checked addition or
  subtraction on each column. The proof distinguishes opposite signs
  and operand order. In the moving case, reject a duplicate last slot
  before writing. Establish the moved key, repaired sparse entry and
  cleared victim. The issuer is responsible for fresh generations.
  This proves local relationships, without a global completeness or
  uniqueness theorem for arbitrary stores.
* Windows x86-64 default locked suite passed 1,027 with 106 ignored.
  All 267 tests in 24 suites passed with their opt-in cases enabled.
  Counts overlap. The [matrix](../tests/std_stress.rs) ran 48 dev and release builds
  across C and Cranelift. All exited zero. Each release backend also ran
  eight passing controls and detected eight faults. The new models
  cover 8,400 lookup inputs and 1,024 removal and reuse transitions
  per run. Forcing generation zero gave exit 21. Clearing the last
  inverse entry on the last transition gave exit 22.
* Windows C produced 61,440 and 11,264 byte store executables in dev and
  release. Cranelift produced 60,416 and 14,336 bytes. Linux x86-64
  via Zig C, the [target file](../examples/inline_buffer/linux-x64.toml)
  and Ubuntu 24.04 under WSL executed both store builds (40,128 and
  22,408 bytes) and both profiles of both models. All exited zero.
  The two Linux release faults also returned 21 and 22. No Linux
  Cranelift or macOS execution for these examples. The freestanding
  documentation example was checked only.
* All 18 [audit replays](#audit-inventory) passed. Std documentation
  tests gave 30 verified, five expected failures and three conditional.
  Rust formatting and Hue lint checks passed. Clippy completed with
  the same 374 warnings across 155 groups. Editor grammar, token and
  color checks passed, including 689 keyword occurrences in 47 std files.
  The [native measurements](../benchmarks/systems/REPORT.md#sparse-lookup-and-removal)
  show identical code with and without the four lookup guarantees.
  Erasing the two method contracts and ten assertions in the store
  control also left the generated code unchanged.

### Paired initialized columns · 2026-12-27

* `ee502ea` supports one layer of in-place buffer children with integer
  metadata. The checker preserves each backing's identity through slices,
  entry snapshots, aliasing writes, guarded copies and call effects.
  The [observation rule](RECORD_INVARIANTS.md#paired-columns) keeps
  adjacent appends together. Constructors still need field access.
* The [separate store implementation](../examples/paired_store/ops.hue)
  verifies 30 obligations for push, six for read and 55 for removal.
  Removal checks the remap of one sparse coordinate and both dense
  columns. The [audit](#audit-inventory) reports 151 independent obligations
  across the reachable example. No assumption, unchecked read or terminating
  check. A general sparse map, concurrent mutation and external storage
  remain open.
* Windows x86-64 locked Cargo run passed 1,010 with 106 ignored.
  The nine affected suites passed 99 with one ignored after the additional
  independent-child regression. The 23-suite opt-in run passed 251.
  Counts overlap. All 40 native workload builds exited zero, including
  the new store on both C and Cranelift in dev and release. Each release
  backend also passed six controls and detected all six injected faults.
  This includes stale coordinate 2 instead of 1 (exit 3) and the wrong
  selection after the final case of the vector model (exit 40).
* The store's Win64 executables measured 55,808 and 9,728 bytes for C
  and 55,296 and 10,240 for Cranelift, dev and release respectively.
  Zig C with `examples/inline_buffer/linux-x64.toml` produced 19,496 and
  13,712 bytes for Linux x86-64. Both exited zero on Ubuntu 24.04 under
  WSL. The Linux release vector model exited zero and its faulty version
  exited 40. No Linux Cranelift or macOS runtime evidence for this demo.
* All 16 audit replays passed. Std doc tests had 29 verified, five
  expected failures and three conditional. Formatting and editor checks
  passed. Clippy completed with the same 374 warnings across 155 groups.
  The paired example has no Hue lint warnings. See the [measurements](../benchmarks/systems/REPORT.md#paired-columns).

### Record methods and independent tests · 2026-12-27

* `04fc0d3` verifies value and write guarantees through a direct
  initialized array field. The [separate impl](../examples/inline_buffer/ops.hue)
  proves 17 obligations for push, six for read, 27 for removal and six
  for truncation. The caller proves the values for insert, refill through
  an existing view, removal to empty and padded record reads. No trust,
  unchecked operations or explicit terminating checks in the example.
* `214ceea` retains strict order from checked entry-value equalities.
  A [generic caller](../tests/inline_write_limits.rs) can append and read
  a previously live row chosen at runtime. Reading the new row as the old
  one fails. Preserve the regressions for result-dependent guards, changed
  lengths, writes through aliases and wrong inputs. The persistent cache
  recognizes proven `HUE-M002` initialization checks. Editing a value
  source, widening a limit or adding an extra store invalidates affected
  warm reports and matches clean verification.
* `1f352fa` separates the demo's native value comparisons from the
  facts available to the optimizer in the caller. Passing the pre-refill
  value to that test must return 2. Keep the [independent model](../tests/fixtures/std_stress_dense_mixed.hue)
  for all 16,384 removal and refill transitions across the four-step
  schedules. It compares eight slots per transition, including duplicates.
  A fault on the final transition returns 1.
* Windows x86-64 locked Cargo suite through the compiler change passed
  998 with 106 ignored. The 22-suite opt-in run at `04fc0d3` passed
  235 and 16 opt-in suites on the updated compiler passed 202. After
  separating the test comparison, all 75 tests across seven affected
  suites passed including the native matrix. Counts overlap. The 36
  workload builds all exited zero. Each release backend also ran four
  passing controls and four faulty programs. The stale pool read returned
  35, both row corruptions returned 1 and the stale value returned 2.
* On Linux x86-64 via Zig C and Ubuntu 24.04 under WSL, the final inline
  buffer exited zero in dev and release (17,872 and 14,104 bytes) and
  the stale release build returned 2. The dense and mixed release models
  returned zero and their faulty copies returned 1. No Linux Cranelift,
  macOS or freestanding execution in this checkpoint.
* [Matched measurements](../benchmarks/systems/REPORT.md#record-contracts)
  show the two padded-row comparisons folded in the dense caller, with
  release code smaller by 48 bytes on C and 176 on Cranelift. The
  fixed-array read kept identical code across proof, trust and unchecked
  forms. The representative checker retained 304/304 warm hits. Cold
  timings varied by run order. No general throughput claim.
* The [audit inventory](#audit-inventory) covers 15 clean verifications
  and baseline replays. Formatting passed. Clippy completed with the same
  374 warnings in 155 groups. Editor grammar, tokens and 684 std keyword
  occurrences passed. Std docs gave 29 verified, five expected failures,
  three conditional and zero unexpected failures. Hue lint reported no
  warnings on the inline demo or element model. The dense and mixed
  stress fixtures retain eight and three one-outcome branch warnings.
  The comparison script checks the exact changes against a hand-folded
  control. The proof does not cover arbitrary memory or a full sparse map.

### Slice write limits · 2026-12-27

* Through `1a66504`, `copy_at`, `swap_at` and `swap_remove` prove 18,
  23 and 30 obligations respectively. Each helper limits writes to
  one or two entry positions on a direct initialized mutable Copy slice.
  `array::get` still proves six obligations. No trust, unchecked operations
  or explicit runtime checks in these helpers. The current whole-library
  totals are in the [audit inventory](#audit-inventory).
* [Static controls](../tests/slice_writes.rs) cover aliases, offset views,
  early exits, helper effects, disjoint slices and restored writes. For all
  nonempty windows of a four-cell backing, every ordered pair of writes
  and observer index gave 120 preserved cells and 80 rejected stale claims.
  A generic caller can preserve a symbolic row through all three helpers
  when the row precedes both destinations. Weakening that condition fails.
  [Warm cache tests](../tests/inline_prefix_cache.rs) reject a wider clause,
  an extra store and a substitution of trust for an independent proof.
* On Windows x86-64 the full locked Cargo suite passed 977 with 106
  ignored. The 21-suite opt-in run passed 215/215. Rerunning the six
  affected suites including later regression additions passed 55/55.
  Counts overlap. All 32 native stress builds exited zero. Both release
  backends caught the stale pool handle with exit 35. A wrong replacement
  and an extra store in the std helper now both fail verification. The
  runtime fault moved into its caller and produced exit 1 on both backends.
* Linux x86-64 C via Zig in Ubuntu 24.04 under WSL ran the inline and
  element workloads in dev and release. All four returned zero. Dense
  release std and local control returned zero and the faulty caller
  returned 1. No Linux Cranelift or macOS execution in this checkpoint.
* [Native and compiler measurements](../benchmarks/systems/REPORT.md#slice-write-limits)
  include 24 executions with matched PE code and Cranelift IR across
  the three guarantee levels, plus the 4,096-case byte-move comparison.
  The separate pinned-std compiler workload retained 304/304 warm hits.
  Both cold verification medians rose in that noisy comparison.
* Formatting, editor grammar, tokens and all 684 std keyword occurrences
  passed. Documentation tests gave 29 verified, five expected failures,
  three conditional and zero unexpected rejections. Clippy
  completed with the same 374 warnings in 155 groups as before.
  Hue lint retained six one-outcome branch warnings on the dense runtime
  comparison and none on the element workload or inline buffer.
* The limit cannot describe an arbitrary range or a nested record's live
  prefix. Keep the independent runtime model for the full buffer method.
  A C contract remains a conditional dependency regardless of test count.

### Generic element values · 2026-12-27

* Through `005ae3f`, Windows x86-64. The full `cargo test --locked
  --no-fail-fast -j 4` run passed 963 with 106 ignored. A separate
  20-suite run including native, async, cache, policy and Win32 tests
  passed 203/203. Counts overlap. Avoid overlapping Cargo relinks and
  execution on Windows. One earlier run hit OS error 32. Another hit
  a same-tick temp directory collision. After `aa4b6b2`, the regression
  and eight repeated 12-thread memory test runs passed.
* `array::get`, `clone::copy_at`, `memory::swap_at` and
  `collections::buffer::swap_remove` prove 6, 16, 20 and 28 obligations
  respectively, with no conditional sites. Preserve the Copy boundary.
  A scheduled handle could previously be duplicated through an inferred
  generic reference or array. Both fail with `HUE-T015`. A cold recipe
  can still be copied. No claim about concurrent access follows.
* [Static tests](../tests/copy_snapshots.rs) check all 36 choices of two
  store operands against 27 index triples per choice. Two programs pass
  and 34 fail. Corrupting the returned row or the replacement in the
  actual std helper fails verification. Removing just the replacement
  clause rejects the previously warm caller. Restoring it restores
  cache hits. The [deliberately false device premise](../tests/fixtures/conditional_copy.hue)
  leaves its copy guarantee conditional. Both Windows backends trapped
  on the invalid device code when instrumented. In a separate diagnostic
  run with both indices in bounds, both ordinary release executables
  selected 5 instead of 4. No production guard was emitted. A false
  premise voids the language guarantee, so tests must never require
  a specific uninstrumented result on an invalid input.
* All eight [native workloads](STANDARD_LIBRARY.md#fast-paths-and-their-tests)
  passed on Windows C and Cranelift in dev and release, 32/32. Each
  element run checks 256 cases including equal indices and sentinels.
  An extra store to an unrelated row still meets the three explicit
  guarantees. The runtime comparison caught it with exit 1 on both
  release backends. The pool generation fault exited 35 on both.
  [All eight code comparisons](../benchmarks/systems/REPORT.md#element-contracts)
  matched. The stock byte move still passed the separate C comparison.
* Hosted Linux x86-64 C via Zig 0.13.0 executed under Ubuntu 24.04 in WSL.
  Dev and release inline buffers exited 0 at 17,320 and 13,280 bytes.
  The new element fixture exited 0 at 34,608 and 32,016 bytes.
  Release dense std and control exited 0, the extra-store mutant exited 1.
  Use [temporary manifest projects](../examples/inline_buffer/README.md)
  for external targets. No Linux Cranelift or macOS run in this slice.
* Formatting and editor checks passed, covering 684 keyword occurrences
  across 46 std files. Std docs had 29 verified, 5 expected failures,
  3 conditional and no unexpected rejections. Clippy completed with
  the same 374 warnings in 155 signatures as the preceding checkpoint.
  Hue lint had no warnings on the element fixture or inline buffer.
  The dense differential test retains six one-outcome branch warnings
  on explicit length and index comparisons.
* At this revision, the guarantee covered only the named cells.
  See the later write limits for preservation of other rows.

### Inline storage and dense removal · 2026-12-27

* Tested the merged SDK and prefix work through `7532331`. Windows x64
  `cargo test --locked --no-fail-fast -j 4` passed 942 with 106 ignored.
  The 18-suite opt-in run passed 169/169 including both native backends,
  Win32 events, proof caches, policy, storage and CLI. Counts overlap.
  The first full run caught a staged evaluator indexing the runtime
  local table. The original raw-operation regression and the new
  staged-construction rejection both pass after `8594380`.
* The independent finite model checks 75 store and publication cases
  plus 25 reads across lengths and indices 0 through 4. Tests include
  alias identity, a different owner, a stale cache after switching length
  fields and refusal of C exports. The example has no local trust,
  unchecked access or terminating proof check. In both Cranelift profiles
  the specialized push, read and std swap removal have no conditional
  branch, trap or call. The other four buffer helpers are absent. No
  generated clearing of the four spare elements was observed.
* All seven [stress workloads](STANDARD_LIBRARY.md#fast-paths-and-their-tests)
  passed in Windows dev and release on C and Cranelift, 28/28. The dense
  removal control exited 0 on both release backends. Writing the removed
  element back into its own slot still passed the existing access proof
  and failed the independent row comparison with exit 1 on both.
  The stale lease control still failed at exit 35 as intended.
* [Inline buffer](../examples/inline_buffer/) binaries exited 0. Windows
  C and Cranelift dev executables were each 55,296 bytes. Release C was
  9,728 bytes and Cranelift 10,240. With the example's hosted Linux
  x86-64 target, Zig 0.13.0 compiled and linked the C output. Both ELF
  executables ran under Ubuntu 24.04 in WSL, dev 17,248 bytes and release
  13,280. A temporary Linux project using the dense fixture and the same
  target returned 0 with std, 0 with the local control and 1 with the
  wrong-row edit. No Linux Cranelift or macOS run in this matrix.
* On the Windows debug compiler the median verification phase for
  `examples/inline_buffer` was 4.9982 ms clean and 0.0678 ms warm.
  For `tests/fixtures/std_stress_dense.hue` it was 116.4185 and 0.0776 ms.
  Use `verify PATH --timings --json --clean --repeat 11` and compare
  with `--proof-cache FRESH_FILE --repeat 12` without `--clean`, excluding
  the warm-up. Both warm runs ended with 10 hits and no misses. Six
  functions are reachable in each audit. Host load varied during the
  suite. These timings describe proof reuse only.
* Formatting, example lint, editor tests (680 keywords in 46 std files)
  and std doc tests passed. The latter had 27 verified, 5 expected
  failures and 3 conditional. Clippy completed with 374 warning messages
  in 155 distinct signatures compared with intake's 368 in 152. The
  differences are large diagnostic error results in the concurrently
  merged C bridge and driver paths. Strict lint remains outstanding.

### Native SDK boundary · 2026-12-27

* Keep `use C`, Clang AST imports, checked FFI effects, explicit native exports,
  existing C layout and Cranelift lowering, and archive contract validation.
  The [external target driver](../crates/huec/src/driver/external.rs) adds
  target-selected C emission, adapters, startup and artifact inspection to
  the normal build. Host-native C and Cranelift both support `--emit-header`.
* Ran the [mock project](../examples/vendor_sdk/) on Windows x86-64 with
  GCC/G++, in Hue, native and generated-main modes. Checked PE64 symbols,
  callback 12, C++ round trip 33, exception status -901 and packet 34.
  Cross-built both explicit lifecycle variants with Zig 0.13.0 and ran the
  Linux x86-64 ELF files under Ubuntu 24.04 on WSL. Both returned zero.
  Verified the conditional audit and negative ABI, capability and trust cases.
* Tested warm builds after changing an SDK constant and a Hue export, including
  stale prototype rejection and recovery on the same output path. Exercised
  a local static library, startup object and opt-in local file packaging and
  deployment simulations. No console SDK, device or proprietary files involved.

### Validation through range copies · 2026-12-27

* Windows x64 only. `cargo test --locked --no-fail-fast -j 4` passed
  907 with 98 ignored. The focused matrix with opt-in native tests passed
  157/157 including C, Cranelift, storage, trust instrumentation, CLI,
  Win32, target, cache and policy cases. Counts overlap. An earlier full
  run had one temp-directory collision under concurrent contract tests.
  After adding a process-local counter, 26 consecutive invocations of
  that suite passed, including 25 with eight test threads.
* All five std workloads ran on both backends in both profiles, 20/20.
  The pool control returned 0 twice. Deleting only the generation check
  on read in a private copy still passed scalar verification but returned
  35 on both backends, exactly the expected stale-handle failure.
  Each range run covered 1,000 byte triples and three extreme inputs.
  The DEFLATE test compared all 512 bytes and refused all 102 truncated
  inputs. Its C dependency remains conditional.
* Win64 release Cranelift median time per overlapping move in a 256-byte
  buffer fell from 12.68 to 7.02 ns for 8 bytes, 51.08 to 10.26 ns for
  64 bytes and 218.18 to 16.54 ns for 240 bytes. The C control alongside
  the latter measured 15.82 ns. The benchmark checked 4,096 triples against
  C per run and used four explicit external boundary sites. The stock std
  code has no local trust premise or unchecked read. Its verified proof
  covers the source. The backend and host routine remain trusted.
* The four one-read variants ran successfully in all 16 builds. Erasing
  a proved condition cost no runtime branch in this comparison. This
  supplies no evidence that adding unchecked sites improves throughput.
* Formatting, Clippy, editor and std doc tests passed. Clippy still emits
  the same 368 warnings with 152 distinct signatures as intake. The editor
  checked 678 occurrences in 46 std files. Documentation tests had 26
  verified, 5 expected failures, 3 conditional and no rejected or
  unverified examples.

### Earlier validation through local scalar trust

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
| examples/inline_buffer | 7 | 0 | 0 | 146 | 0 |
| examples/paired_store | 6 | 0 | 0 | 151 | 0 |
| examples/sparse_store | 8 | 0 | 0 | 331 | 0 |
| std_stress_sparse_survival.hue with sparse_store modules | 10 | 0 | 0 | 344 | 0 |
| std_stress_sparse_keyed.hue with sparse_store modules | 14 | 0 | 0 | 338 | 0 |
| examples/record_invariants | 4 | 0 | 0 | 15 | 0 |
| examples/component_store | 3 | 0 | 0 | 50 | 0 |
| examples/manual_storage | 21 | 0 | 0 | 173 | 0 |
| examples/core_freestanding | 6 | 0 | 0 | 23 | 0 |
| examples/foreign_index | 1 | 2 | 3 | 3 | 8 |
| examples/systems_cli | 12 | 9 | 14 | 140 | 58 |
| examples/window_events | 3 | 5 | 11 | 0 | 9 |
| std/src/lib.hue | 227 | 80 | 101 | 1073 | 130 |
| tests/fixtures/std_stress_sparse.hue | 8 | 0 | 0 | 39 | 0 |
| tests/fixtures/std_stress_dense.hue | 6 | 0 | 0 | 116 | 0 |
| tests/fixtures/std_stress_dense_mixed.hue | 5 | 0 | 0 | 100 | 0 |
| tests/fixtures/std_stress_elements.hue | 12 | 0 | 0 | 169 | 0 |
| tests/fixtures/std_stress_ffi.hue | 7 | 8 | 5 | 20 | 105 |
| benchmarks/systems/range_copy/main.hue | 1 | 3 | 4 | 31 | 5 |

All twenty audits passed `--deny-unchecked` and baseline replay, with
zero inactive trust sites, unchecked reads, missing contracts and explicit
terminating checks. The std sites comprise 74 foreign contracts, 16 C sources
and 11 trusted C sites. Ordinary error branches are outside that count. None
of the examples uses a local trust directive. The documented C contracts
and allocation decisions remain subject to review. Test-only scalar
premises and failing checks live in regression fixtures.

### Remaining work

* **Installation and cache follow-up** - Keep the [existing cache](BUILD_CACHE.md)
  from `b310c10` and automatic per-user discovery from `1ef8778`. Installed
  Windows builds already separate versioned std resources from disposable
  entries. Exercise fresh installation and upgrades through Inno Setup.
  Compare cold, warm and clean builds across relocated projects, compiler,
  std, toolchain, header, policy and target edits. Keep explicit overrides.
  Measure additional backend reuse separately from existing persistent
  syntax, pattern and typed-body reuse. Run on Linux and macOS hosts.

1. Keep auditing assumption propagation, cache invalidation and native
   erasure. Expand policy granularity and make individual obligations
   traceable to the premises they use. The current graph is per function.
2. Keep [store-owned generations](../examples/sparse_store/) protected
   from package resets and cross-store handle confusion. Extend indexed
   write summaries through delegated insertion. Preserve independent array
   coordinates, visibility and the observation boundary for each write.
   Relate range-copy contents to an entry snapshot across loop iterations.
   Current induction forgets element facts for the entire backing array.
   Establish arena identity and lease generations across handles.
3. Recheck reachability and costs as services expand. Add platform services
   in usable slices, including text, networking, concurrency, graphics
   surfaces, input and DPI. Validate other hosts on their own hardware.
4. Measure incremental edits to real application dependencies, runtime
   workloads and peak memory. Retain paired source and artifact evidence.
   Current measurements cover clean and no-change builds, process startup
   and a narrow in-cache byte move. They do not model engine throughput.
5. Extend external targets only with matched frontend layout, verifier,
   compiler, runtime and object tests for the new ABI. Require authorized
   SDK and hardware validation before claiming device support. Keep C++
   object models and vendor lifecycles behind narrow C adapters.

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
8. Measure persistent frontend reuse separately from proof and native hits.
   Start with large modules, verify span and target identity on relocation,
   and charge serialization and I/O to the benchmark. Recheck imports,
   policy and current proof obligations. Measure changes in std import
   closure, proof snapshot costs and additional native backends separately.

For each step, publish the tested revision, commands, scope, trust sites,
counterexamples and unresolved work here or in a linked evidence note.
Run focused tests before full regression, formatting and lint. Keep changes
in local commits. Preserve previous results when recording a new baseline.
