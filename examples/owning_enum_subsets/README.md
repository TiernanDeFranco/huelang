# Owning enum subsets

`Choice[Left,Right]` retains the full parent discriminant, union and ownership classification. Narrowing consumes the source once and requires proof of membership. A boundary creates abstract ownership only for legal alternatives. Actual native destruction is still selected by the original tag.

The initial profile uses existing all-data-bearing owner enum transfer rules, direct by-value functions, builtin Option, and consuming methods. References, boxed/array/record storage, arbitrary generics, indirect or foreign calls, and owner parents containing unit variants remain deliberately unsupported.

From this directory:

```sh
hue verify main.hue --deny-trust --deny-unchecked
hue run main.hue --backend c
```

The independent C allocation oracle in `tests/owning_enum_subsets.rs` verifies four allocation/free pairs, each allocation-refusal branch, and absence of duplicate destruction or leaked owners across boundary narrowing, moves, and match.
