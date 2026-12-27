# Hosted monotonic clock

`std::os::monotonic_nanos()` returns `Option<u64>` in nanoseconds from an
unspecified monotonic origin. Compare samples from the same running host;
this is neither a wall-clock timestamp nor a promise of nanosecond precision.
The native implementation uses Windows QueryPerformanceCounter or POSIX
CLOCK_MONOTONIC, reports any conversion or host failure as None, and does
not allocate. Its C boundary is explicitly trusted; sampling is not a proof
that every possible host clock is correct.

The example samples 64 times and rejects a backwards or unavailable clock.
Run `hue verify . --audit --json` and `hue build . --backend c --release`
or `--backend cranelift` on a supported host. A freestanding target rejects
this OS import even if its heap policy permits allocation. Test the native
C conversion boundaries separately with `tests/fixtures/os_clock_conversion.c`.
Windows x86-64 C and Cranelift execution have been checked. POSIX code is
provided but was not executed in this Windows checkpoint.
