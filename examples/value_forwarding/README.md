# Forward compile-time values between generic functions

A declared value may be passed into another specialization, including
checked integer arithmetic and ordered multiple parameters.

    fn quadruple<T: Copy; N>(input:[T;N])->[T;N*4] {
        let doubled=duplicate::<N>(input);
        duplicate::<N*2>(doubled)
    }

The example reaches exact 3- and 6-element duplicate instances from
quadruple::<1+2>(input), and additional 2- and 4-element instances from an
inferred call. Swapped and expanded matrix dimensions are also forwarded.
Only these observed specializations are generated, and every instance
passes the ordinary semantic and proof pipeline. No runtime value
argument is needed.

Value expressions are restricted to checked compile-time integer
arithmetic over literal or declared value parameters. A runtime local
cannot supply a value argument. Invalid arithmetic, conflicting layouts,
or runaway specialization rejects compilation. Both ordinary branches
remain type-checked.
