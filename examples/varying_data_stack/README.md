# Varying integer data-stack fills

Two ordinary data-stack arrays are populated from an arbitrary checked loop
index (not a constant), including modulo, checked integer conversions and
integer arithmetic. The verifier checks a representative symbolic iteration
and the full initialized prefix. Native lowering recognizes the scalar loop
and commits its full prefix before the per-element stores.
