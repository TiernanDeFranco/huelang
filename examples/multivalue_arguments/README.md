# Infer fixed array extents across arguments

The scalar first argument does not obscure dimensions of later fixed-array arguments. Typed reference arrays, array literals and statically declared factory results select concrete N/M specializations. The three effectful arguments change the same counter in a known order; native execution checks 1,2,3 and the selected payloads. Conflicting repeated extents reject. Tests check warm changes to later dimensions. For unknown shapes or expressions requiring algebraic inversion, supply explicit numeric value arguments.

`hue verify examples/multivalue_arguments/main.hue --deny-trust --deny-unchecked` and build native both C/Cranelift dev/release.
