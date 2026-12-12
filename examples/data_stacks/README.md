# Mesh scratch buffers

`[Vertex]` and `[usize]` use separate bounded data-stack regions. The buffers
grow in place, so the first vertex view stays valid through later appends. The
triangle reader receives ordinary slices and handles invalid corner indices
with `Option`. A second triangle exercises the fallible append path.

```powershell
hue check examples/data_stacks
hue doc std/src/array.hue --test
hue build examples/data_stacks --backend cranelift --out mesh.exe
.\mesh.exe
```

The executable returns zero when both mesh sizes produce the expected corners.
