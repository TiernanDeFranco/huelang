A concrete owning enum may include unit variants. A proper subset retains the
original tag and native union layout; a unit variant has no payload or free.
An included unit arm is required for exhaustive matching; a consuming narrowing
must prove membership. Ownership moves transfer the whole value or sole supported
record field, and ordinary cleanup releases only the active payload at runtime.
The new mixed profile supports concrete direct by-value calls, a single direct
field with plain Copy siblings, and the existing Option wrapper for a direct sum.
It excludes borrowed owner entry, FFI, function values, generic transfer,
arbitrary nested or multi-owner wrappers, and boxed/array owning subset values.
