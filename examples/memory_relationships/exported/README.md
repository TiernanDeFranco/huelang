# When does an ID check survive a call?

[The app](main.hue) reads a slot through `observer` and passes the same
slot through a writable reference to [another package](logic/lib.hue).
The guard checks the generation at runtime. The package's `read` requires
equality with the **current** generation. Hue checks that requirement at
each call; it does not insert another generation comparison.

- `lookup`: the path `update -> set_payload` writes only `value`. The
  original guard still holds. The observer sees 42, not the old value 10.
- `lookup_after_refresh`: `refresh` writes both fields. The first guard
  rejects a token that was already stale (-1). The second reads the live
  generation again and rejects a token that just became stale (-2).
  If it still matches, the new payload is 55. Rechecking a **copy** of
  the old generation instead fails to establish the post-refresh equality.
- `route` does the corresponding test for ranges. The private write to
  `pair[1]` maps back to `packet[2]`, leaving the guard on `packet[1]`
  valid.

These are sequential operations on one live object. Generation equality
alone does not prevent identifier reuse, wraparound, or concurrent
mutation. This example deliberately allows a refresh to retain the old
generation; it is not an allocator.

## Reproduce

From the repository root:

```text
hue verify examples/memory_relationships/exported --clean --json
hue run examples/memory_relationships/exported --backend c
hue run examples/memory_relationships/exported --backend cranelift
cargo test --test memory_relationships private_write_changes_recheck_only_the_related_caller_facts
```

The test edits a temporary copy, never the example. Look at
`verification[].write_footprint` in the JSON. For both the helper and
its wrapper, parameter 0, projection `[1]` means the second field,
`value`. Changing 42 to 43 requires rechecking the private body, not
the caller's safety proof. It would still change the answer, which is
why the native example also checks returned values.

Replace the same store with `(*slot).generation = 7;` and the projection
becomes `[0]`. Neither public signature changed. The proof cache now
rechecks `set_payload`, `update` and `lookup`. At `read(observer, token)`,
Hue reports HUE-M009: it cannot establish the required equality after the
write. The independent `lookup_after_refresh` proof stays cached.
Clean verification and cached verification must agree on the failure.

Safe Rust can express this design too, for example by borrowing the
payload field separately or ending the shared borrow and borrowing again.
The distinction here is that Hue follows a write through a whole-record
parameter across a checked source dependency and uses its inferred field
effect to discharge an explicit equality requirement. A native library
signature by itself does not supply that evidence.
