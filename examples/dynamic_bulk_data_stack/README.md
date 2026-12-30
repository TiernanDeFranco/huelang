# Runtime-sized data-stack fills

An immutable runtime count bounded by a precondition determines the exact
initialized extent. Test zero, one, page-crossing and 100000 values, then pop
and append. A separate fallible push can refuse exactly at logical capacity;
the verifier keeps conservative shared facts for uncertain results.
