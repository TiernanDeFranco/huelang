# Verification audit

Run `hue verify path/to/project --audit --json` to emit a machine-readable
`hue.verification-audit.v1` manifest. The command still performs the ordinary
verification pass. The manifest records every conditional boundary found in the
checked program, its source location, scope, premise, reason, direct and
transitive reached-call dependencies, and the guarantees that remain
conditional on that premise. Foreign sites carry the source text of their
declared `postconditions`. Dependencies are conservative at function
granularity. The audit does not attribute an individual proof step to a
particular scalar premise. The `functions` array gives each audited function
a stable qualified ID, its direct and transitive conditional site IDs, and its
actual reached-call dependency lists.

For a whole-library audit, pass the active compiler's own std entry.
Use `std/src/lib.hue` with a checkout build or the installed
`std/<std_sha256>/src/lib.hue` with its packaged compiler. Check that
`audit.functions` contains expected helpers such as
`std::collections::sparse::lookup`. A different copy of the module
index can yield a zero-function report. That provides no library evidence.

`conditional_sites` counts boundaries in the active graph. Every application
function is a root. A declaration, its C source and a call can produce three
separate entries. `inactive_trust_sites` counts
local trust statements and trusted C expressions in typed source that the checker did not
reach on a checked path. Those sites do not add conditional guarantees to their
function, but they remain visible in `sites` and `--deny-trust` rejects them.
`missing_contracts` counts bare foreign declarations without a trust contract.
Their function status is `UNAVAILABLE`. An unused declaration yields an
`INCOMPLETE` audit without a compiler error. Calling one fails verification.
Use `--deny-trust` to reject even unused declarations in CI.

The current audit inventory covers scalar `#trust` statements, trusted foreign declarations and calls,
trusted native-caller boundaries, inline trusted C, external C sources and
headers, linked native libraries, and allocation-success assumptions.
`unchecked_sites` counts active [one-read bounds opt-outs](SPEC.md#one-unchecked-fixed-array-read).
The only supported category is `bounds` on a fixed integer array. Each entry
records its reason, source, array type, index, exclusive bound and empty
guarantee list. `inactive_unchecked_sites` counts unreachable opt-outs.

Active standard-library modules contribute their external C source and header
locations. Those locations list the reached foreign or trusted-C functions that
depend on the module. Pure helpers in the same module are left out of that
dependency list.

Within `audit`, `VERIFIED` means all active functions were available and
no rejected function, unchecked operation or conditional site was found. `CONDITIONAL` means the Hue obligations passed,
but one or more listed premises remain outside independent Hue proof. `REJECTED`
means ordinary checking failed, or an audit policy rejected the program. A
conditional result is useful evidence and is not a claim that the external
premise is true.

`proven_obligations` counts obligations in independently verified functions.
`conditional_obligations` separately counts successful obligations in
conditional functions. This conservative attribution can include independent
steps in a function that uses trust elsewhere. Inspect the function's
`transitive_sites` to review its full premise set. Rejected and unavailable
functions contribute to neither total.

`UNVERIFIED` takes precedence over `CONDITIONAL` when an unchecked read
is reachable. Its callers retain both `transitive_sites` for trust and
`transitive_unchecked_sites` for unverified reads. `unverified_obligations`
counts other successful checks in those functions. A zero exit code alone
does not establish full verification.

CI can reject any conditional trust with
`hue verify path/to/project --audit --deny-trust --json`. This emits the same
manifest, marks the audit `REJECTED`, and adds diagnostic `HUE-V015` with the
first offending location and a non-zero exit status. Use the manifest as a
review artifact. Its site IDs, locations, categories and scopes
make additions visible in a diff. `--deny-trust` covers the categories currently
implemented by the audit. Unsupported categories remain explicit in the
manifest so a policy cannot silently assume broader coverage.

## Review a change in CI

Save the UTF-8 output of a successful `hue verify PROJECT --audit --json`.
Use a reviewed file from the base revision as the input to
`hue verify PROJECT --audit-baseline reviewed.json --json`. Both the full
response and the nested audit object work. The baseline supplies no facts
to the checker. It can only make CI stricter.

* `HUE-V016` lists new sites, changed declarations or premises, and new
  transitive site IDs per function under `audit.policy.changes`. A new call
  to a wrapper can make a previously independent function conditional even
  when the foreign interface is unchanged. Removing a dependency is allowed.
* `HUE-V017` rejects missing or malformed files, inconsistent inventories,
  duplicate IDs, missing dependency references, unsuccessful baselines and
  mismatched targets, schemas or supported categories. Review changes in
  the compiler or build settings before generating a replacement.
* `--deny-unchecked` rejects unchecked operations with `HUE-V018`, independently
  of trust. For a proof-only project combine it with `--deny-trust`.
* Each policy implies `--audit`. Event streaming
  cannot be combined with these policies. An ordinary compiler error still
  fails the command before policy comparison.

IDs include the source line and column. Moving a site can require review.
The manifest includes Hue source text at the boundary. Protect it like the
source tree. Review external C files, native binaries and build inputs
separately. A matching declaration cannot attest to their contents.

Audit output has no runtime instrumentation. Trusted foreign code is not
dereferenced or executed to test a premise. Runtime checks requested by Hue
source contracts retain their ordinary semantics and are separate from this
inventory.

The `terminating_checks` array locates explicit terminating guard branches
in the checked control flow. It includes local `#[check(...)];` statements
and entry requirements with a panic fallback. `proven_true` and
`proven_false` report independent branch evidence. `undetermined` covers
unknown or conditional outcomes. Inspect emitted IR to see which checks
remain after specialization. Recoverable branches and user-written error
paths are ordinary control flow outside this count.

## Compare proof and assumption changes

Run `hue verify PROJECT --audit-diff reviewed.json --json` to compare against
a previous successful audit without applying the stricter baseline policy.
The ordinary verifier still runs and any ordinary error still fails.
The same delta also appears in `--audit-baseline` output, including rejected
new trust dependencies. The JSON object `audit.diff` uses schema
`hue.verification-diff.v1` and contains:

- Added, removed and changed assumption sites, with both source records.
- Added, removed and changed functions, including proof context, obligation
  counts, reached dependencies and independently summarized effects.
- Per-function proof-site differences, compared as a multiset of codes and
  source text (not machine-specific paths or line numbers).
- Terminating guard counts and outcome changes from the checked CFG,
  not a count of checks surviving machine-code optimization.
- `review_required` and `policy_changes`: the changes which the stricter
  baseline policy would reject.

Each function audit now carries `proof_sites` with source locations, diagnostic
codes, source text and the function's proof context; a local proof site in a
conditional function is not an unconditional guarantee. It also carries its
verified effect summary, including whether allocation may be reached. Older
v1 manifests without these fields are accepted and marked as lacking those
measurements; their absence is not treated as an effect or proof change.

An obligation count may decrease because a check is no longer needed, so the
delta is not a proof of program equivalence or a claim that fewer obligations
mean weaker safety. This comparison never adds facts, authorizes assumptions,
or substitutes for `--deny-trust`, `--deny-unchecked` or `--audit-baseline`.

## Test a scalar premise

Prefer `#[assert(slot < 4)];` when the bound follows from the code. Handle
bad input explicitly or use `#[check(slot < 4)];` for deliberate termination.
For a documented external guarantee that is absent from the interface,
`#[trust(slot < 4, reason = "Device reports a two-bit slot")];` records the
premise, its reason and its source. The [spec](SPEC.md) limits it to one
integer comparison. The checker still checks operand validity.

`hue build PROJECT --instrument-trust --json` reports local guards in
`native.instrumented_local_trust`. Test the last valid input and the
first invalid input in separate processes. Check the failure mode and
inspect normal output for erasure. The [native regression](../tests/trust_instrumentation.rs)
uses slot 3 and slot 4 against limit 4. It also checks a
[generic copy](../tests/fixtures/conditional_copy.hue) whose two possible
reads are both in bounds. The wrong device code can select a different
value. Its `CopiedFrom` clause stays in `conditional_ensures`, the caller
inherits the trust site and a caller assertion cannot reuse the clause
as an independent fact. Run bad inputs only with instrumentation.
Neither success nor instrumentation promotes conditional evidence to proof.

## Test a scalar foreign guarantee

`hue build examples/foreign_index --instrument-trust --json` instruments
direct calls to reviewed FFI imports. In each supported comparison the
left side is the unsigned integer result (up to 64 bits). The right side
is a literal, a direct input of the same unsigned type or, for `usize`,
the length of a direct C slice argument. Combine comparisons with `&&`
and `||`. The comparisons are `<`, `<=`, `==`, `!=`, `>=` and `>`.
Both native backends use the original arguments and the returned scalar.
No argument expression or call is repeated. Failure traps immediately
without unwinding, before the caller can use the result.
Unsupported foreign postconditions and taking the address of an instrumented
import fail the instrumented build. The checker and its proof cache are
unchanged. The build JSON lists declaration spans in
`native.instrumented_postconditions`. These describe emitted guards.
Only an executed test demonstrates that a guard fired.

For a [real codec boundary](../std/src/compress/deflate.hue), run

```text
hue verify tests/fixtures/std_stress_ffi.hue --clean --audit --deny-unchecked --json
hue build tests/fixtures/std_stress_ffi.hue --backend c --release --instrument-trust --out decode.exe --json
./decode.exe
```

Repeat with `--backend cranelift`. Match the two recorded declaration
locations to the encode and decode contracts. A raw decoder result above
2,147,483,647 denotes an error. Otherwise its byte count must fit **both**
the destination length and the caller's budget. The [fault tests](../tests/stdlib_compression.rs)
violate each bound separately, with the other still valid. A third edit
accepts a complete stream with an extra byte. The size guard correctly
allows that result, while the independent API test detects the bad status.
Run `cargo test --locked --test stdlib_compression --test trust_instrumentation
-- --include-ignored --nocapture` with the native tools configured.

No additional load through a foreign pointer is performed. These guards do
not check pointer retention, memory effects, allocation success, callbacks
or the absence of races. The guarantee remains conditional even when a test
passes. A false declaration invalidates all results relying on it and can
cause invalid memory access in a normal build. Keep instrumentation explicit
and test the smallest possible interface. See [the fault injection
test](../tests/trust_instrumentation.rs) and [example](../examples/foreign_index/).

## Native interfaces and external targets

Inspect `audit.foreign_boundaries` in `hue verify --audit --json`. Each
entry describes the symbol, call direction, target convention, parameter and
return shapes, callback signatures, effects, ownership, lifetime and no-unwind
obligations. A declaration alone is unproven. A reviewed import or a Hue
export relying on it is conditional. An independently verified export still
requires the native caller to supply ABI-valid data.

An [external target](EXTERNAL_TARGETS.md) with native inputs adds a conditional
site for its adapters, startup objects and linked libraries. Review the locally
resolved SDK and toolchain as well as the manifest digest. The build trust policy
uses `target::<name>` for this site. Use `--deny-trust` on verification to
reject external assumptions and `--instrument-trust` on deliberate test builds.
