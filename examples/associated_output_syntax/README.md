# Associated output syntax

`trait Iterator[Item]` declares an implementor-defined output, distinct from caller-provided angle-bracket inputs. This example uses an output-only trait, named and positional impl bindings, import aliases, a partial named output constraint, and `I[Item]` / `Counter[Item]` type projections. Leading slice and fixed-array syntax and expression indexing are unchanged.

```sh
hue verify examples/associated_output_syntax --deny-trust --deny-unchecked
hue build examples/associated_output_syntax --backend c --release --out associated-output
```

Concrete exported providers now use existing scoped selection, with output constraints checked after selection. Bounds/defaults on output declarations and inferred `_` output definitions are supported; two independent directly bound receivers can constrain and project their outputs independently; see the neighboring pair example. Old body `type Item;` / `type Item=...` and `I::Item` forms remain supported for existing code. For an unqualified concrete projection, import the trait defining the associated output; multiple matching visible traits are an error.
