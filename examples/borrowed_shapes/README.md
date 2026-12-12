# Borrowed shapes

The fixed `shapes` array stores two read-only descriptors in insertion order. Each descriptor names live concrete storage and its selected `Shape` implementation. `measure_at` accepts a slice of those descriptors. Its precondition proves the index is valid and it calls both operation slots. `measure_pair` accepts a reference to the fixed array and `measure_one` accepts a descriptor by value.

```powershell
hue verify examples/borrowed_shapes
hue build examples/borrowed_shapes --backend cranelift --release --out shapes.exe
./shapes.exe
hue ir examples/borrowed_shapes --cranelift --release
```

On the supported x64 backends, a descriptor is 16 bytes with 8-byte alignment. A witness table keeps one immutable pointer per executable method. Building the array and dispatching its methods perform zero heap allocations. The original `Circle` and `Rectangle` values stay in their original storage and keep their concrete layouts.

The Win64 release Cranelift output for `measure_one` takes the data and witness addresses in two registers. It loads the function from the witness table and calls the loaded address directly. The C backend uses an indirect jump through a typed receiver adapter. `measure_concrete` uses a direct branch or call to the selected method in both backends. `known_circle` uses a direct call too, since its immutable trait binding was formed from a known local in the same block. The emitted executable contains no witness load in either direct case. The comparison isolates the dispatch instruction shape. The wrappers have different stack and register setup.
