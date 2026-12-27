# Verification model and evidence

See [Proof contracts](CONTRACTS.md) for named predicates, specification helpers, pre-state values and built-in memory queries.

Use [verification audit](VERIFICATION_AUDIT.md) for a machine-readable inventory of foreign, native-caller and allocation assumptions, reached dependencies and CI policy.

The [memory model](MEMORY_MODEL.md) defines what an execution may do. This document separates those obligations from how the current frontend attempts to discharge them.

## Obligations

| Operation | Conditions at the operation |
| --- | --- |
| Read, dereference or view creation | The named storage instance is live. The typed projection is aligned, in bounds and initialized. Access has the required permission. A view preserves the correct provenance and extent. |
| Raw pointer dereference | A tracked provenance proof identifies the required object or subobject. A nullable or even known nonnull address without tracked provenance cannot establish this obligation. |
| Raw-to-reference conversion | The raw address's tracked projection supplies alignment, and the object is live, in bounds and initialized. A writable reference requires write permission on the target. |
| `init(raw, value)` | The raw address names a live, writable and uninitialized whole Copy object. Both that state and the resulting value are checked before the store. |
| Write or initialization | The destination is live and writable, with a valid typed projection and replacement. Initialization creates one valid value. Replacing a value obeys its cleanup rules. |
| Move or destruction | One live owner is consumed. Moved-from storage has no initialized value. Every cleanup obligation is discharged once on scope exit or transferred with ownership. |
| Allocation or relocation | The authorized provider supplies suitable unique storage. Initialization precedes use. Successful relocation preserves the moved contents and ends the old backing lifetime. |
| Integer arithmetic | The result fits the integer type, and division and remainder satisfy their domain conditions. |
| Option extraction | The option is present along this path. Ownership transfer follows the ordinary value rules. |
| Call or proof directive | Actual arguments satisfy the callee requirements and memory boundary. Assertions hold where reached. Guarantees hold on normal returns. Invariants hold at entry and across reached back edges. |
| Trusted foreign effects | Every declared access has the required provenance, extent, initialization, and capability. Handle, callback, and thread effects also prove their protocol conditions. |
| Declared iteration bound | Direct runtime loop body entries have a supported structural upper bound no greater than the declared limit. |

Checking a proof predicate also requires its evaluated operations to be safe. A predicate cannot establish its own precondition. Directives generate no execution or recovery behavior. At an entry boundary, a declared requirement describes the domain of permitted calls. The implementation is analyzed within that domain. An impossible declared domain permits no call. Inference may not manufacture a contradictory domain.

## Current proof strategy

Lower syntax into typed expressions, instructions and numbered CFG blocks. Evaluate inexpensive facts locally first. Keep intervals and selected value relations, array extents, initialization, option tags, allocation identities, pointer permissions, and compact storage histories. Fork at an unknown condition and refine reusable facts on each edge. Scalar straight-line functions avoid a worklist.

### Expression facts

| Fact | Current analysis |
| --- | --- |
| Exact | Literals, checked computations over known operands, assignments, selected projections and verified exact results. |
| Constrained | Integer intervals, Boolean branch facts, known option tags, and relationships between integer values and backing lengths. Signed exclusions inside an interval generally need separate paths. |
| Partially known | An array extent can be exact while its elements are unknown. An optional payload's facts can be conditional on presence. |
| Unknown | Use the type's value domain when no supported fact applies. Unknown values still carry applicable proof obligations. |

The same arithmetic interval transfer supports normal expression checking and pure branch refinement. Reflexive subtraction is exact for the same tracked integer value. Mathematical no-ops such as adding zero preserve its identity. Equality creates two nonstrict order edges, and a lookup can compose through one intermediate symbol with a bounded search. This suffices for a guard such as `i == j && j < items.len()` to prove `items[i]`. For a fixed capacity, the checker can also follow one recorded edge to an intermediate value's narrowed upper bound. Thus [`key < used && used <= capacity`](../examples/memory_relationships/arena.hue) works in either order. This lookup is bounded to eight outgoing edges and needs at least one strict comparison to prove a strict bound. Pure branch observations include live scalar dereferences, exact array projections, lengths and supported checked arithmetic. They cannot bypass the memory checks on evaluated expressions.

For direct arithmetic equality postconditions, the checker can remember up to 16 checked integer terms per block. Terms match on operator, integer type, and operand values or stable snapshots. Recomputing a matching term can prove an exact return equality. Writing a different input value cannot reuse the old operand identity. The table is cleared before control-flow state compaction.

A write through an alias changes the facts associated with its possible targets. Previously copied values keep their own snapshots. Relocation invalidates old backing identities. A tracked local growable array records its exact length and capacity on each reached path. Arbitrary affine relations, general path satisfiability and unbounded symbolic induction remain outside this analysis.

For a range view, the typed IR has a subslice operation with a base and two endpoints. The checker retains the backing identity, the subobject projection, a backing-relative offset, the view length and its permission. It proves the construction bounds and checks each subsequent index against the view length. Exact indices update the corresponding backing element. A bounded but unresolved index snapshots a conservative range of possible positions when the pointer forms. A verified writable call maps known element effects through the caller's view offset. Unresolved effects widen affected contents conservatively. `Readable`, `Writable`, `Initialized`, and trusted C reads use the view's extent. `Disjoint` translates both regions to backing coordinates. Unproven construction bounds, indices through range views, and their direct call requirements fail verification. [Origin tracking and native elision](MEMORY_OPTIMIZATION.md)

For shared storage, the verifier keeps exact per-path strong and observer counts. It checks that a retain cannot overflow (`HUE-M020`) and that each consuming operation has a live release obligation. A final strong release invalidates the payload even if observer metadata remains. Failed pointer access reports the allocation, borrow and release sites. An expired upgrade returns `None`, and verified extraction rejects it as an absent option. Cleanup and ordinary branch exploration use the same verifier rules as unique ownership. Unmodeled cross-call ownership and concurrency are outside this proof subset.

A failed local bounds or presence proof can supply an entry-condition candidate. Only supported conditions over unchanged inputs can move backward through calls. Re-run the callee with those candidates. Publish them only after verification succeeds, then discharge them for each caller. Call graph components run callee first. Successful return states join into a bounded-size summary of integers, booleans or options. Integer joins use the interval hull, and option payload facts join across present returns only. A fact must still hold when every represented return is considered. Summary changes invalidate caller proofs with dependencies on the old contract. Recursive components check declared preconditions internally and publish verified guarantees only after group completion. A writable call currently needs a completed callee proof. An unknown write footprint widens to the reachable writable views. Value facts invalidated by a write are discarded before subsequent checks. A live Copy value taken before a write is a separate value.

The slot-map transfer checks the receiver as an initialized place and verifies write permission for insertion and removal. Locally constructed maps track touched slots and generations. An unknown map or a write through a verified mutable call boundary yields conservative optional results. Fixed capacity remains known by type. Lookup and removal always check the key internally, so a missing or stale key produces `None`. Subsequent `.inner()` follows the ordinary presence rule.

Generic bodies verify `T: Copy` as an opaque, initialized value with no pointer provenance or cleanup obligation. The frontend checks this restriction on every inferred type argument. Direct calls carry those types in the IR. The verifier substitutes them into the callee contract and applies the same pointer, bounds, effect and initialization checks as for a concrete function. A writable call discards affected storage facts using the concrete caller type. Incremental checks track the generic signature and verified callee summary as dependencies.

The loop checker explores representable states at the header and closes a path when it sees an identical abstract state again. It checks reached invariant instructions at entry and back edges. A supported unit-step counted loop checks a symbolic header under the stable bound and verifies one arbitrary guarded iteration. A scalar slice store invalidates facts about elements while preserving its extent. The exit establishes equality with the bound. A supported `ens` can communicate that relation to callers after an independently verified non-releasing writable call. General induction and processed-region contents require richer abstractions. [Counted loops and quantified ranges](SYMBOLIC_LOOPS.md)

A straight-line function whose only effect is adding or subtracting one integer parameter through one writable scalar reference can infer a representability requirement. The verifier checks the body again under the inferred operand relation. Each invocation establishes that relation from caller facts, and a verified update applies the resulting value to the known caller place. General writable calls still use conservative invalidation. A verified `@T` return can carry joined integer bounds or exact Boolean content for a scalar `T`. Both summaries are cache dependencies. Their consumer does not rerun the callee body.

A proof-context `for j in lo..hi { predicate }` is true when the pure predicate holds at each index in the half-open `usize` range, including the vacuous empty-range case. Endpoints are evaluated in the surrounding scope. The verifier checks exact finite instances or proves the predicate for a fresh arbitrary member under its range bounds. Every reached access still needs its own proof. Nested ranges share one bounded proof budget.

## Trust and results

Record construction, transfer and mutation can also discharge
[`HUE-M024` type obligations](RECORD_INVARIANTS.md). The normalized
comparisons and declaration spans are part of the record fingerprint. A
successful test or an imported foreign layout cannot supply these facts.

`Session::check` is the project acceptance API. A local verifier report can contain unresolved metadata such as reached callees. Only project checking composes those callee outcomes into an acceptance decision. Parsing, lowering, macro expansion and staged evaluation are prerequisite phases. A failure in any of them rejects the project.

A proof site is recorded only when its obligations have passed. An allocation-success premise is an explicit build assumption. Verification output records the direct premise sites and transitive dependencies, including across recursive groups. A report for a rejected function may still contain sites proved before rejection.

Proof failure distinguishes a concrete `VIOLATION` from `UNPROVEN`. A site can be invalid in an abstract state without an established concrete path to that state. JSON uses `contradiction: true` when the current facts rule out a valid operation, even if feasibility remains unproven. Unsupported analysis and budget exhaustion carry separate analysis-limit tags. Diagnostics include the primary operation and any established caller facts, call traces, origins and invalidation history. Fixes involving a guard let the programmer choose the other branch's behavior. A `requires` change transfers proof to all callers. An `ensures` or `invariant` requests more proof and grants no unchecked fact. All fixes are checked again.

A soundness argument for the full implemented subset still needs a simulation between reference executions and abstract states, coverage of each transfer rule, preservation under cache reuse and summary composition, and the link from emitted cleanup to language exits. Finite tests supply independent evidence for specific operations and domains.

## Independent reference tests

[`tests/reference_model.rs`](../tests/reference_model.rs) generates Hue programs from finite concrete models. The heap model uses a live-generation flag, one owner binding, and ordinary element values. It exercises every length-three trace over reads, writes, moves, growth and explicit destruction. Both original aliases remain tied to the original generation. The test compares acceptance against the first invalid event or successful completion, and accepted reads and lengths carry expected-value assertions derived outside the compiler.

The scalar model uses a fixed three-element array, concrete branch inputs, and Rust checked `i8` arithmetic to compute expected outcomes before checking Hue. Additional bounded cases check loop results, branch-local stack expiration, recursive allocation dependencies and clean versus warm outcomes. Regression fixtures cover unsupported analysis, contracts, false assertions, generated code and proof invalidation. The model is test-only and intentionally does not run arbitrary Hue programs.

The bounded record model compares field reads with two independent concrete cells after overlapping and disjoint pointer writes. It also checks a copied record snapshot and derives the expected acceptance of a subsequent array access. Match regressions check both tags, payload cleanup, redundant patterns and exhaustiveness.

The [range model](../tests/slice_model.rs) checks nested and overlapping writes and disjointness against absolute offsets in a Rust array. Separate regressions check stale proofs, foreign view bounds, lifetime and reallocation diagnostics, and clean versus cached verification. The sequential arena example uses initialized fixed storage and verified helper contracts. Thread creation, raw arena allocation and pointer arithmetic are outside this subset.

Diagnostic regressions check codes, exact source sites, known facts, missing obligations, repair text and relevant history. HuEdoc can also require a specific rejection and check a nearby working repair. That keeps examples of definite violations, missing proofs and analysis limits tied to the checker. [Negative documentation examples](HUEDOC.md#examples-that-must-fail)

Marked source documentation examples are checked through the same frontend. The documentation runner reports failures at the enclosing source comment and preserves the example-local diagnostic. [Source documentation guide](HUEDOC.md)
