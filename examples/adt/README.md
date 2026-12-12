# Algebraic data types

`Shape` holds any shape. `Shape::Circle` and `Shape::Rect` identify individual variant types. The checker proves each conversion before the corresponding `Area` implementation can read the payload.

`finish` accepts the open recording type and returns the finished type. The example uses a Copy recording description. Its type describes the transition, and deterministic consumption of a linear GPU resource remains a separate concern.

`Expr` stores recursive edges as checked indices into a slice. The example checks that children come before their parent, proving both bounds and a decreasing traversal.

Run `hue verify examples/adt` or build and run `hue build examples/adt --out adt.exe`. Inspect size and stride with `hue symbols examples/adt --json`.

See [enum semantics](../../docs/SPEC.md#enums) and the [layout measurements](../../benchmarks/ADT_LAYOUT.md).

Compile-fail examples cover [invalidated narrowing](../invalid/enum_narrow_after_write.hue), [inline recursion](../invalid/enum_inline_cycle.hue), and [incomplete matching](../invalid/enum_nonexhaustive.hue).

