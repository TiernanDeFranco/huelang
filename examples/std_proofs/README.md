# Importing standard-library proofs

`hue verify examples/std_proofs/main.hue` checks this example. `hue run examples/std_proofs`
builds and runs it.

- **Initialize through a pointer.** `CanInitialize(slot)` says the address points
  to writable storage that does not contain a value yet. `init_slot` requires
  that proof and guarantees the slot has a value afterwards. Its caller reads
  the value directly, with no extra check. Give it an already initialized slot
  and verification fails.
- **Read only what was copied.** The output array has four slots. If the copy
  writes only two, `ReadablePrefix` verifies the two-element view, and Hue
  rejects a view that also includes unwritten slots.
- **Reuse a guard.** One ordinary `if index < values.len()` satisfies the
  called function's `req`. Equality is not enough. The std function `swap_at`
  likewise rejects an index equal to the length.

The integration tests exercise the accepted source and reject six edits. They
also compare generated output after expanding `CanInitialize` and removing
the successful `ReadablePrefix` assertion: neither adds runtime instructions.

Two checker limits surfaced while building this example. `take` verifies
`ens: [*slot == None]` in its own body, but the checker does not currently
recover that tag fact at this caller, so the example checks it at runtime.
The special uninitialized-output loop requires an explicit `Initialized`
postcondition; a named `ReadablePrefix` postcondition does not substitute for
that clause today.
