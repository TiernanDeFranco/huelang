# Wide power-of-two division benchmark
Windows i9-9900K, release native backends. C harness calls actual Hue export
1,000,000 times per run, varying both words; checksum 13328230614395735296
matches independent direct C shift/mask oracle in every run. QPC includes
the C harness PRNG/loop and function call; no claim of whole-program speedup.

Before: same compiler with std::num.hue immediately before power_shift.
After: current std library and same compiler. Five runs in ns/call:
C before: 469.915 469.925 471.836 472.744 470.259; median 470.259.
C after: 5.283 5.371 5.253 8.892 5.290; median 5.290; 88.9x.
Cranelift before: 2521.015 2521.518 2497.642 2499.547 2504.958; median 2504.958.
Cranelift after: 41.663 41.254 41.754 41.406 41.231; median 41.406; 60.5x.
