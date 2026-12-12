# Data-stack arrays

Use `[T]` for growable, scope-local scratch with finite capacity and stable addresses across append. `[T; N]` is fixed inline storage. `@[T]` owns growable provider-backed storage. `&[T]` and `&mut [T]` borrow an initialized range.

```hue
fn scratch() -> i32 {
    let mut vertices: [i32] = data_stack(3);
    let mut indices: [usize] = [];
    vertices.push(10);
    let first = vertices[0..1];
    indices.push(0);
    vertices.push(20);
    first[0] = 42;
    return vertices[indices[0]];
}
```

A typed local declaration with an array literal reserves 64 elements and initializes its literal prefix. The contextual constructor `data_stack(N)` starts empty and accepts a literal capacity of 1 through 4096, limited to 1 MiB per region. Elements require a pointer-free fixed Copy layout. Supported scalars, records and fixed arrays qualify. An unresolved generic element layout does not qualify, though generic slice APIs can consume the initialized prefix.

- `len()` reads the initialized prefix length. `capacity()` gives the fixed reservation.
- `push(item)` requires spare capacity after evaluating `item`. Verified push emits a direct append without a capacity guard.
- `try_push(item)` evaluates `item` once and returns false when full. Failure preserves the array state after argument evaluation. Append preserves existing views and their extents.
- `pop()` returns `Option<T>`. Successful pop reads and removes the last initialized element and ends all existing view and address lifetimes for that backing. Empty pop returns `None`.
- Indexing, iteration and slicing use the initialized prefix. Writable slices from a mutable local can overlap. Writes through either alias update the common backing.

The Memory Checker models each activation as fresh logical storage. C and Cranelift reserve one aligned zero-filled backing symbol per local per emitted function instance. Physical zero-fill gives no Hue initialization evidence. Scope exit ends the lifetime and makes the reservation available to later visits to the same binding. Native code needs no heap provider or runtime provenance counters.

A region may not belong to a recursive call component. Taking a function value or packaging a dynamic trait implementation that can reach a region is rejected because an indirect call or worker could reenter it. Direct calls may borrow ordinary slices under the usual lifetime and effect rules. Native callbacks and exports are checked for reentry. Foreign code enters through those interfaces and must release shared borrows by return. The executable entry point and compiler-private symbols are outside the foreign calling interface. [Foreign trust](FFI.md)

`HUE-T048` diagnoses invalid storage positions and capacities. `HUE-M040` reports failed push capacity with length, capacity and the reservation site. `HUE-M041` reports unsupported reentry.

```text
hue check examples/data_stacks --memory --json
hue build examples/data_stacks --backend cranelift --deny-trusted-c --out mesh.exe
```

The report counts capacities, alignments, backing bytes and scalar static payload bytes in typed source. Link-time reachability and native specialization can change actual symbols. Heap use and foreign assumptions describe the verified entry's transitive summary when a program entry exists. Native frame size and peak live bytes remain unknown. Freestanding checking can prove this subset needs no allocator. The C-backed [`x86_64-qemu` target](NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu) links data-stack reservations into static RAM and reports the linked footprint and reserved stack. Peak stack usage and general board RAM budgets remain unproved.

Current reuse covers repeated execution of the same binding. Region sharing across bindings, virtual memory reservation, recursive and thread-local regions, destination-passing returns, and variable-size fields need more layout and lifetime rules. Heap-to-inline lint and optimization require preservation of allocator effects and allocation failure.

Hue adopts stable backing across growth from Goose. Its bounded layout follows the fixed-region direction in Goose's WebAssembly proposal while Hue keeps explicit heap owners for independently managed objects. [Goose overview](https://aardappel.github.io/goose/) [Implementation notes](https://aardappel.github.io/goose/docs/implementation.html) [Independent dynamic data](https://aardappel.github.io/goose/docs/design/owning_dynamic_data.html) [WebAssembly proposal](https://aardappel.github.io/goose/docs/design/wasm.html)

See the [mesh example](../examples/data_stacks/) and [measurements](../benchmarks/DATA_STACKS.md).

### Follow-on representation work

A caller-owned construction region would need an initialized-prefix and capacity contract. A failed construction must specify whether it restores the incoming prefix. Variable-size records need checked field alignment and offsets. A sequential layout can walk record sizes, while random access needs a separately accounted offset index. Growth of an earlier field must preserve the later records or use a verified relocation that invalidates affected views.

Virtual-address reservation alone cannot prove that physical memory is available. A hosted region that commits pages on demand needs an explicit failure model. A bounded target needs a RAM reservation and checked or proven capacity before growth. [Goose stack assignment and destinations](https://aardappel.github.io/goose/docs/implementation.html#62-stack-assignment)
