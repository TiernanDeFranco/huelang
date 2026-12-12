# Growable shapes

`@[Shape]` starts as an empty owner. The program appends five circles and rectangles using `try_push@`. Each payload lives inside its array slot alongside the implementation witness. The rectangle's alignment is 16 bytes. The local `known_shape` example erases and moves a circle without allocating.

`@[&Shape]` stores five borrowed descriptors into the same payloads. `ordered(&views)` sees a read-only descriptor slice and returns the order-sensitive checksum `12345`. The `for shape in shapes` loop borrows each owning element in order and computes the same checksum. A normal run exits with status zero.

```powershell
hue verify examples/growable_shapes
hue build examples/growable_shapes --backend cranelift --out growable-shapes.exe
./growable-shapes.exe
hue build examples/growable_shapes --backend c --out growable-shapes-c.exe
./growable-shapes-c.exe
```

The fifth insertion can request a larger backing. If that request is refused, the program reads its original borrow and returns status `14`. After a successful append, the old inline borrow is stale and the program takes fresh borrows. The verifier rejects use of the old borrow along that path. [Ownership, failure and dispatch rules](../../docs/TRAIT_COLLECTIONS.md)
