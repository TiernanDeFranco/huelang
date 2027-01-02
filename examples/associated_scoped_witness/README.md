# Scoped associated output witnesses
Two independently imported providers implement the same caller input application
`Graph<u32>` for one receiver, selecting different associated output types.
Each module selects its provider using the existing lexical `use impl` syntax.
Optional output equality constraints validate the selected witness rather than
selecting a provider. The same generic function therefore returns a different
concrete output type when called under a different lexical selection.

```sh
hue verify examples/associated_scoped_witness --deny-trust --deny-unchecked
hue build examples/associated_scoped_witness --backend c --release --out scoped-witness
```
