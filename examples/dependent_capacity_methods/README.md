# Dependent-capacity methods

`Buffer<T; N>::grow` returns a `Buffer<T; N*2>` and fills its new capacity. `expand` is the equivalent associated constructor. Calls on capacity 3 then 6 create exactly the required capacity 6 and 12 records, and the explicit associated call on capacity 5 creates capacity 10. The compiler does not recursively generate capacity 24 just because the `grow` declaration exists.

The requested method is resolved against its exact visible receiver head. Extent arithmetic, type arguments and proofs are then validated on the materialized record and method. Unselected dependent methods can remain deferred; selecting a method with an oversized or invalid computed extent fails. Recursion is bounded by the existing specialization/replay budgets. No runtime capacity field or dispatch is introduced.

```powershell
hue verify main.hue --deny-trust --deny-unchecked
hue build main.hue --backend cranelift --release
```
