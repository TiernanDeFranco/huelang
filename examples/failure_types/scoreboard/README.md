# Fixed-capacity shot history

Record four signed scores in order, without allocating. A full history refuses
another score without overwriting an existing one. The project has a
`heap = "forbid"` build policy.

`src/main.hue` is the behavior oracle: it checks the empty history, accepted
values (positive, negative, and zero), full-capacity refusal, preserved values,
and out-of-range reads. A nonzero exit identifies a failed check. Run the
canonical example with `hue run examples/failure_types/scoreboard` from Hue's
root (or use the parent repair loop to keep temporary build outputs off the
checkout).

The repair loop replaces only `src/scoreboard.hue` in a temporary copy. The
bounds mutant changes `>=` to `>`, allowing the first past-end index through;
the Memory Checker must reject it before execution. The behavior mutant stores
zero instead of the supplied score; it passes checking, but the executable
must return 3. Neither mutant is loaded during ordinary checking of this
folder.
