# Linked list relationships

Start with `A → B → C`. Erasing the node after A leaves `A → C`.
The arena reserves a few inline slots; a handle carries a slot number and
a generation number. No heap allocation or unchecked pointer is involved.

- `SameSuccessor(a, b)` means both links have the same slot **and** generation.
  `splice` promises the new predecessor record inherits B's successor.
  Hue proves the promise and transfers it to the caller. The caller's
  `#assert` checks that the fact survived the function boundary; it emits no
  runtime branch. A splice that keeps A's old link fails verification.
- `retire` proves the node is no longer live and its generation advanced.
  The caller deals with a saturated generation before it mutates the list.
  Skipping the generation increment breaks the helper's postcondition.
- `lookup` tests liveness and generation for actual runtime handles. The
  executable checks that B stops resolving, even after the slot holds a new
  value with a fresh handle. A caller cannot extract an unchecked `Option`.

The compile-time contract applies to the **updated record value**. The example
tests the whole arena mutation natively. The current verifier does not prove
the same relationship when asserted on a fresh read from the runtime-indexed
array after those writes. This isn't a proof of reachability, lack of cycles,
or the issuing list's identity. A plain key must stay with its own arena.

```text
hue verify examples/linked_list
hue run examples/linked_list --backend c
hue run examples/linked_list --backend cranelift
cargo test --test linked_list
```
