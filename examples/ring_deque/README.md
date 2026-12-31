# Caller-backed, allocation-free deque

Use `std::collections::ring` with a caller-owned initialized array `[Option<T>; N]`. Retain the new private-metadata cursor returned by each successful push or pop. Both ends, logical lookup and wrapping work at any capacity including zero. Refusal preserves storage and cursor; a successful pop clears exactly its one slot. Calls are O(1) with no integer division or modulo. Stale cursor copies or swapping underlying buffers are not a supported logical use. All physical indexing remains checked by the verified code.

Run `hue verify examples/ring_deque/main.hue --deny-trust --deny-unchecked` and build/run native C and Cranelift. The same source verifies with `#[target(freestanding)]` added (native hosted run uses the unannotated file). The Python oracle `benchmarks/systems/ring_deque_oracle.py` produces 64 deterministic cases, 768 operations, and tests both backends and profiles.

The constructor establishes zero head and length and preserves the requested capacity.
Both pop contracts preserve capacity, reduce length by one on success, and preserve
head and length on refusal. The cursor contracts cover metadata. Test slot contents
separately with `python benchmarks/systems/ring_deque_oracle.py PATH_TO_HUE OUTPUT_DIR`.
The oracle compares capacity, length, every live item and the first out-of-range
lookup against Python's deque after each step. Zero is a valid item. The process
exit code identifies the failing case (1 through 64).
