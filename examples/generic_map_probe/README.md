# Generic slot scan proof candidate (internal, not public Map yet)

Ordinary `MapKey` equality/hash supports custom Copy key records. This candidate checks dynamic-size read-only bucket slices, validates tags/indices, crosses tombstones, stops on empty or match, and records the first reusable slot. It uses an allocation-free bounded first-eight fast path, then a logarithmic-depth binary partition of the remainder into chunks of at most eight. A normal first-bucket hit never recurses; worst-case traversal examines every bucket in order. Recursive range guards make progress explicit and ensure returned positions are bounded. No trust/unchecked/terminating checks; ordinary recoverable guards remain and bounds are independently checked. This is not yet the public Map or a claim of fully proven semantic table invariants, runtime gains or removal correctness. The compiler still rejects general dynamic loop proofs with HUE-M091; a future verified CFG induction should replace this transitional fallback with an ordinary iterative scan. Bounded inherent methods and generic owning columns remain pending.

`hue verify examples/generic_map_probe --audit --deny-trust --deny-unchecked` succeeds. `python examples/generic_map_probe/oracle.py <temporary-directory>` generates chunk-oracle.hue and independent JSON expectations: 76 deterministic cases over capacities 1 through 257, including wraparound, collisions, full/absent, tombstones, bad tags and out-of-range dense indices. Builds/runs with native C and Cranelift in dev/release all return 0. The 145-function oracle audit discharged 1506 obligations with zero trust, unchecked or terminating checks. No blanket benchmark claim. The simple example 63 functions / 1097 obligations. Actual generic Map still not exported.

## Typed payload lookup and replacement

The internal probe now resolves a dense index using a generic key policy,
loads an independently generic Copy payload with `lookup<K:MapKey,V:Copy>`,
and supports replacing exactly one live value via `find_index` and
`replace_at<V:Copy>` (returns the old value or None). The caller separates
read-only key/index resolution from the one-writer operation: the direct
combined writable call with four read views was rejected by HUE-M090, so
we retain the verified boundary instead of suppressing it. Invalid indices,
corrupted tags, absent keys and mismatched lookup column lengths return None;
a failed update does not write. The caller owns the table invariant that a
resolved index and payload column refer to the same table without intervening
structural modification. This deliberately remains an internal candidate,
not the public Map and not a general alias, ownership, insertion, or removal
proof. No runtime-allocation or throughput claim.

Generate `oracle.py <dir>` then `payload_oracle.py <dir>` in this order. The
second extends the independent 76-collision/corruption expectation set by
checking value lookup, old payload return, and every slot after replacement;
plus mismatched column/out-of-range write and a custom key with a custom
record payload. Exact native C and Cranelift dev/release all return zero in the
78-case suite. Final audit: 170 independently verified functions / 7466
proven obligations, no trust, unchecked or terminating checks. Preserves the
original generic bucket scan oracle. Compiler disk headroom remains limited;
actual bounded inherent typed Map methods still need compiler work.
