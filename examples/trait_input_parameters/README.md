# Caller input parameter bounds, defaults and names
Caller input arguments in angle brackets are ordered or named, with omitted
arguments filled only from declared defaults. They are distinct from
implementor output bindings in brackets. Defaults are resolved in the trait
declaration's scope, can reference other caller inputs, and do not depend on
implementor outputs. Caller input defaults containing associated projections
are currently rejected before witness discovery; output defaults resolve
concrete projections in declaration scope and bound parameter projections
through their exact selected trait. Each actual concrete implementation validates declared
caller input bounds with the same typed Copy and visible trait-witness checks
used for output bounds.

```sh
hue verify examples/trait_input_parameters --deny-trust --deny-unchecked
hue build examples/trait_input_parameters --backend c --release --out trait-inputs
```
