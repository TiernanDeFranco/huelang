# Multiple compile-time value parameters

The value arguments determine array dimensions at compile time. The
element type is inferred normally from the matrix. Explicit arguments
are ordered exactly as the parameter list declares them.

    fn transpose_flat<T: Copy; Rows, Cols>(
        matrix: [[T; Cols]; Rows]
    ) -> [T; Rows * Cols] { ... }

The example transposes a 2-by-3 matrix and a 3-by-2 matrix into different
six-element layouts, using explicit and inferred value arguments. The
borrowed corner function proves independent row and column obligations.

Run:

    hue verify examples/multivalue_generics/main.hue --audit --deny-trust --deny-unchecked
    hue build examples/multivalue_generics/main.hue --backend cranelift
    hue build examples/multivalue_generics/main.hue --backend c

The compiler matches direct named extents in the first argument's nested
fixed-array type, including a borrowed array. Repeated names must agree.
At most eight value parameters are accepted; explicit arity must match.
No extra runtime length argument or heap storage is introduced.
