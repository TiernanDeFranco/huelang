# When does a worker stop using my storage?

[Run the batch](main.hue) and [check the rejected versions](checks.hue).
The first successful call operates on an interior view of one array:

```text
backing         42 | 1  2 | 3  4 | 77
items[0..mid]        ^  ^
items[mid..len]             ^  ^
after batch work 42 | 4  5 | 9 11 | 77
after seam reuse 42 | 4  5 |90 11 | 77
```

The caller rejects empty partitions. For a valid runtime midpoint the two
half-open ranges do not overlap. Hue checks the ranges in backing-array
coordinates, plus each worker's isolation. `batch` reads the first element
on each side and writes `90` at the seam *after* the submission returns,
while the pool is still open. The test also passes a heap-backed view, saves
a scalar, releases the owner, and uses the scalar afterward. The three
valid splits (1, 2, 3) request pools of 4, 2 and 1 participants; a successful
run does not imply every background thread was scheduled.

## Where the proof ends

The result is **CONDITIONAL**. In [the declarations](../../../std/src/parallel/disjoint.hue),
`Spawn` binds each callback to the corresponding slice for a synchronous
batch. [The native adapter](../../../std/src/parallel/disjoint.c) passes a
stack-local job to [the pool](../../../std/src/parallel/pool.c). The
submitter also runs work. For a parallel batch it waits until the running
count reaches zero and clears the callback context before returning.
Serial execution finishes inline. Closing the pool joins the persistent
threads, *not* the first point when the submitted slices can be reused.

There is no outstanding batch handle permitting the caller to interleave a
free between launch and completion. That is an API restriction plus a
trusted completion guarantee, not a general proof of arbitrary native
thread lifetimes. A separate thread that returns before completion may
not take a view of caller memory. Safe Rust can also express this pattern
with `split_at_mut` and scoped threads. Here the programmer supplies
ordinary slice expressions and Hue checks their relationship at the call.

| Deliberate change | Expected rejection |
| --- | --- |
| Use overlapping views with different relative offsets | F021: the partitions share one element |
| Write to a shared static in a worker | F018: the callback is not isolated |
| Pass a caller reference to an unscoped thread starter | F022: a returning start cannot borrow caller storage |
| Release the backing before submitting its view | M003: the storage is no longer live |

From the Hue root:

```text
hue verify examples/memory_relationships/workers/main.hue --json
hue run examples/memory_relationships/workers/main.hue --backend c --out workers-c.exe
hue run examples/memory_relationships/workers/main.hue --backend cranelift --out workers-cranelift.exe
hue test examples/memory_relationships/workers/checks.hue --json
cargo test --test worker_relationships -- --include-ignored
```

On Windows set `HUE_TEST_PORTABLE_CLI` to the matching packaged Hue CLI
for the native matrix. [Tests](../../../tests/worker_relationships.rs)
pin the trusted boundary, compare clean and warm checks after editing and
restoring the valid example, check the diagnostic site for each rejected
case, and run both native backends in debug and release.
