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

`conditional_sites` counts reached trust sites. `inactive_trust_sites` lists
trusted C expressions present in the typed source that the checker did not
reach on a checked path. Those sites do not add conditional guarantees to their
function, but they remain visible in `sites` and `--deny-trust` rejects them.
`missing_contracts` counts bare foreign declarations without a trust contract.
Their function status is `UNAVAILABLE`, and the audit status is `REJECTED`.

The current audit inventory covers trusted foreign declarations and calls,
trusted native-caller boundaries, inline trusted C, external C sources and
headers, linked native libraries, and allocation-success assumptions. The
`unchecked_sites` count is deliberately zero with `unchecked` listed under
`unsupported_categories`. Hue has no general unchecked directive in this
revision, so the audit does not claim that arbitrary unverified operations are
tracked.

Active standard-library modules contribute their external C source and header
locations. Those locations list the reached foreign or trusted-C functions that
depend on the module. Pure helpers in the same module are left out of that
dependency list.

The top-level status has three meanings. `VERIFIED` means no rejected function
or conditional site was found. `CONDITIONAL` means the Hue obligations passed,
but one or more listed premises remain outside independent Hue proof. `REJECTED`
means ordinary checking failed, or an audit policy rejected the program. A
conditional result is useful evidence and is not a claim that the external
premise is true.

CI can reject any conditional trust with
`hue verify path/to/project --audit --deny-trust --json`. This emits the same
manifest, marks the audit `REJECTED`, and adds diagnostic `HUE-V015` with the
first offending location and a non-zero exit status. Use the manifest as a
review artifact. Its site IDs, locations, categories and scopes
make additions visible in a diff. `--deny-trust` covers the categories currently
implemented by the audit. Unsupported categories remain explicit in the
manifest so a policy cannot silently assume broader coverage.

Audit output has no runtime instrumentation. Trusted foreign code is not
dereferenced or executed to test a premise. Runtime checks requested by Hue
source contracts retain their ordinary semantics and are separate from this
inventory.
