# Inline scene arena

`main.hue` builds a root and child in a four-slot scene, follows the child’s parent link, and removes the root. It reuses the root’s slot and checks that the old link stays absent.

```text
hue check examples/inline_scene
hue build examples/inline_scene --backend cranelift --out scene.exe
./scene.exe
```

The arena is a caller-owned inline array. Its operations take slices and use the slice length for bounds checks, so a caller can supply another capacity. Each lookup checks the index, generation, and presence before returning a copy. A generation that reaches its maximum retires the slot. Keys belong to the scene that issued them. They carry an index and generation, so using a key with another scene is an application error. A key contains no reference and grants no memory access.

Hue verifies reads and writes against the selected backing slice, verifies optional extraction after each presence check, and proves the generation increment cannot wrap. The native test also checks stale-link behavior after reuse. All functions are allocation-free and use no trusted C. The arena has no heap provider, address-stable references, or reset API.

The [generic buffer example](../valid/buffer_edit.hue) covers caller-owned `[Option<T>; N]` storage, replacing and removing entries, and reusing an empty slot. [This rejected example](../../tests/fail/buffer_stale_element.hue) shows how calling `take` invalidates a previously established presence fact.
