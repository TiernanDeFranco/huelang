# Trait and implementation where constraints
Trait and implementation declarations can attach explicit type predicates with
`where Type:Bound`, and implementation type parameters may carry inline
bounds or defaults. A materialized witness verifies the actual predicate using
typed Copy or the actual selected visible trait application. Structural
matching and coherence remain conservative; a different where predicate is
not an exemption from overlap. A cyclic conditional implementation cannot
establish its own required witness. Multiple bounds declaring the same output
name are ambiguous when a declaration projection needs to select one.

The generic implementation defaults in this example fill a parameter only
when the receiver and explicit caller input types leave it unbound. Open
implementation checks run when an actual concrete witness is materialized.
Grouped variant and inherent where declarations are not admitted in this slice.

```sh
hue verify examples/trait_where_constraints --deny-trust --deny-unchecked
hue build examples/trait_where_constraints --backend c --release --out where-constraints
```
