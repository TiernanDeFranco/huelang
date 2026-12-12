# Fixed grouped shapes

`SceneBatch` keeps a fixed array for each concrete shape type. The hosted program requests one allocation and handles failure before borrowing its contents. `Rectangle` requires 16-byte alignment. The `SceneBatch` layout preserves that alignment inside the allocation.

`checksum_ordered` visits a local array of descriptors in the application's chosen order and returns `397`. `checksum_grouped` visits both circles first, then the rectangle, and returns `379`. Its generic helper resolves concrete implementations without dynamic dispatch. The different checksums make the change in order observable.

```powershell
hue verify examples/grouped_shapes
hue ir examples/grouped_shapes --cranelift --release
hue build examples/grouped_shapes --backend cranelift --release --out shapes.exe
./shapes.exe
```

The Memory Checker proves each fixed-index access, applies the trait's result bound to the checksum, and checks that the descriptor referents remain live through the call. The owner releases the entire batch at scope exit. Destroying it before the ordered traversal is rejected.

The inspected Win64 release Cranelift executable emitted three indirect calls for the ordered checksum and three direct calls to concrete specializations for the grouped checksum. Neither checksum contained an index guard.

The example defines its shape types, capacities, and order in Hue source. [Growable shapes](../growable_shapes/README.md) demonstrates the separate verified array path in insertion order. Automatic type grouping remains future work.
