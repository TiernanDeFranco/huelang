# Hue failure types

Start with the primary diagnostic and read its **required** and **reason**
lines. A downstream call error often points to the function with the real
problem. An **unproved** obligation can mean either that the code is wrong
or that the checker lacks the facts to establish it; look at the reason
before deciding whether to fix the code, add a guard, or make a real fact
available through a contract.

| Diagnostic | Why it fails | What to change |
| --- | --- | --- |
| `HUE-M001` | The index is not proved in bounds. In the [scoreboard fixture](../examples/failure_types/scoreboard/mutation/unsafe.txt), a full scoreboard has `slot == len`, so the guard `slot > len` lets the invalid write through. | Reject `slot >= len`. If a call can change the guarded field, recheck it after the call or use the already-checked scalar if you mean the original index. |
| `HUE-M003` | A view can still name storage after release or replacement. Copying a slice copies the descriptor, not its backing or lifetime. | Copy the data you need before growth, or reacquire the view from the current backing afterward. Keep using the old view only on a path where the backing is known unchanged. |
| `HUE-M008` | [Owner-slot refill](../examples/memory_relationships/owner_slots_fail.hue) requires a vacant destination **before** evaluating the move. Other M008 obligations include unique release and transfer. | Move the previous owner out or guard an optional slot with a None check. Confirm cleanup or return of the remaining live owner on each path. |
| `HUE-M009` | An assertion or a call precondition cannot be proved. For example, two views can each be in bounds yet share an element, making `Disjoint` false. | Fix the partition, or guard the call with evidence that actually establishes the requirement. For a false assertion, fix the value or the claim; another assertion does not make it true. |
| `HUE-M012` | The call reaches a callee that was rejected. This can repeat along the call chain. | Find and fix the original diagnostic inside the callee instead of treating each call error as a separate bug. |
| `HUE-M018` / `HUE-PKG002` | A nonallocating function or package interface reaches an allocating path, including through a dependency. The [packet fixture](../examples/failure_types/packet_budget/mutation/unsafe.txt) allocates scratch just to sum two values. | Use a scalar for the checksum, or pass caller-owned scratch when it is actually needed. Choosing a different allocator does not make an allocating path nonallocating. |
| `HUE-M090` (`UNSUPPORTED_ANALYSIS`) | The checker cannot model this operation or verify the combination of memory effects. It is not proof that a concrete bad access exists. | Use a supported shape without changing the intended behavior. For example, pass a tiny inline Copy table instead of passing a read slice alongside a writable cursor to a modular call. |

## See the failure and the fix

| Relationship | Expected failure | Runnable fix |
| --- | --- | --- |
| A call mutates the field behind an alias | [The guard is stale](../examples/failure_types/memory_alias_fail.hue): the helper moves the cursor to the end; reading the live field again no longer uses the guarded value (`HUE-M001`). | [Keep the guarded scalar](../examples/failure_types/memory_alias_fixed.hue): access the original slot using the copy. A second mutable reference to the cursor observes the write afterward. The uses are ordered. |
| Nested writable views into one backing array | [An overlapping partition](../examples/failure_types/memory_disjoint_fail.hue): the header and payload share `frame[3]`. The modular writer requires complete disjoint extents (`HUE-M009`). | [Use adjoining half-open ranges](../examples/failure_types/memory_disjoint_fixed.hue): `frame[1..4]` and `frame[4..7]` share no element. The oracle checks both written ranges and the untouched slots. |
| A copied slice crosses a fallible backing change | [Reuse after successful growth](../examples/failure_types/memory_lifetime_fail.hue): the saved descriptor can still point at the old backing (`HUE-M003`). | [Distinguish failure from success](../examples/failure_types/memory_lifetime_fixed.hue): a refused growth keeps the old view valid. Before trying a successful growth, save the scalar; after the growth, reacquire the view. |

```text
hue test examples/failure_types/assert_fail.hue --json
hue test examples/failure_types/memory_alias_fail.hue
hue test examples/failure_types/memory_disjoint_fail.hue
hue test examples/failure_types/memory_lifetime_fail.hue
hue run examples/failure_types/memory_alias_fixed.hue --out memory_alias_fixed.exe
hue run examples/failure_types/memory_disjoint_fixed.hue --out memory_disjoint_fixed.exe
hue run examples/failure_types/memory_lifetime_fixed.hue --out memory_lifetime_fixed.exe
```

Use `#[assert_fail({ ... })]` to discover the failure code. One diagnostic
inside the block yields `FAILURE_FOUND`; its code is available in
`tests[].actual_code` in JSON. Zero or multiple diagnostics fail discovery.
Pin the result with `#[assert_fail("HUE-M001", { ... })]` for a stable regression
and add a `//` comment explaining the violated obligation. The command
checks these blocks without building or executing the bad code.

## Verification is not a behavior oracle

The [fixture suite](../examples/failure_types/README.md) tests both rejection
and behavior. For example, the steering code can read the array safely and
still apply the wrong dead zone. That variant passes verification but exits
with the test oracle's error code. Fix the calibration logic, not the
proofs or the expected output.
