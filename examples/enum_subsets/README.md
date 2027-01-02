# Enum subset types

`type ActiveShot = Shot[Aiming, Moving]` is the original nominal enum with a checked subset of its original discriminants. The two selected variants retain their different nested named and tuple payloads. An ordinary match covers only the selected variants and shared variant method signatures dispatch over those alternatives. The representation remains the parent enum's tag and union, not a new discriminant or a compact union.

The initial profile uses direct Copy values, with normal proof-checked narrowing and no additional runtime check for a proven same-layout conversion. The Copy example excludes raw/checked reference exposure, arbitrary subset trait witnesses, subset as an opaque generic argument, and native FFI ingress. For the separately restricted direct by-value owning profile, see [owning enum subsets](../owning_enum_subsets/). Concrete generic enum type arguments and ordinary Copy-generic enum payloads are supported.

Verify and run the example from this directory:

```sh
hue verify main.hue --deny-trust --deny-unchecked
hue run main.hue --backend c
```
