# Predicate reduction exhaustive native oracle

Run hue build . --backend c and --backend cranelift, both dev and release.
Independent C code creates 65 randomized/extreme signed/unsigned inputs and
checks 66 prefix lengths x 8 thresholds x 12 comparison cases, 6336 results
per run, 25344 across four profiles. C determines the truth, Hue sees a
shared slice with exact caller count. The FFI boundary is explicit trusted
readable/initialized storage; the predicate loops are independently verified.
