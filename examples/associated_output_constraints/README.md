# Associated output defaults, inference and bounds
A missing output uses its declaration default when provided, otherwise the
compiler infers it from implementation method signatures. An explicit `_`
requests inference. Defaults can refer to caller input names or other output
names and are resolved in the trait declaration's scope. Concrete outputs
must satisfy declared Copy or visible trait bounds. No body evaluation or
runtime type inference is used; instantiated methods still pass ordinary
signature, ownership and proof checking.

```sh
hue verify examples/associated_output_constraints --deny-trust --deny-unchecked
hue build examples/associated_output_constraints --backend c --release --out output-constraints
```
