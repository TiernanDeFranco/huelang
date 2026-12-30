# Access authority and inferred effects

The Memory Checker asks two questions at each access. Does the current program state authorize the operation? What storage can the operation affect?

- Authority comes from the checked place or reference, its provenance and extent, and the current state. A store needs write capability. A load needs initialization. Both need live, in-bounds storage. A raw address needs tracked provenance and the applicable initialization proof.
- Effects describe reached reads, writes, allocation, release, and invalidation. Hue records what code does, including accesses through aliases and writes that restore the entry value. The checker maps verified callee effects through actual arguments and preserves facts about disjoint places.

Local references can share storage. Sequential accesses observe changes on the same allocation. Concurrent operations must establish disjointness or follow the supported synchronization protocol. The current modular checker models two writable slices as separate entry storage only when a full-extent `Disjoint` requirement is proved.

## Declared effects versus inferred effects

Normal Hue functions infer their memory and resource effects; no annotation is required to record their reads and writes. A trusted C interface must declare its effect ceiling because Hue cannot verify the foreign implementation. An ordinary checked native-handle wrapper may declare a bounded `effects` contract too: the body is verified against the permissions, and callers establish each live handle protocol. The same notation does not make ordinary Hue bodies trusted. This is a narrowly supported exception to the earlier effect-frame migration, not a return to mandatory effect annotations. See the [canonical signature conventions](CONTRACTS.md#canonical-signature-conventions).

## Migration audit

An equality at return allows temporary writes. Concurrent reads still need access authority during the call.

| Former check | Evidence used after migration |
| --- | --- |
| Ordinary `Read(place)` / `Write(place)` and `writes` cap reached direct, alias, and call effects | Checked loads and stores still prove capability, liveness, bounds, and initialization. Recorded effects follow storage identity through aliases and propagate through verified calls. |
| Static entries cap observable static access | Resolved static identity and mutability govern access. The checker records inferred static effects and forgets affected facts at calls. An opaque call widens static effects. Native concurrent entries still require independent isolation. |
| `Alloc` / `Dealloc` cap allocation, growth, release and implicit cleanup | `@fn` supplies allocation permission to function effect frames; inline C still declares `Alloc` explicitly. Provider and failure checks cover allocation. Ownership and cleanup govern release and relocation. The checker tracks allocation and invalidation independently of write footprints. |
| Closed frames reject entry-owner transfer and effects without completed evidence | Transfer consumes a unique live owner and invalidates aliases. An unknown write effect widens to reachable writable storage. Calls with unsupported provenance, transfer, or aliasing fail verification. |
| Trait declarations inherit a frame on implementations | Implementations still verify inherited facts and type capabilities. Concrete calls use verified effects. Interface-only calls widen effects. Erased calls require verified witnesses with bounded receiver reads, no writes, and no allocation or release. |
| Trusted imports and inline C declare pointer, callback, worker, and handle effects | Use audited `effects: [...]` metadata at the native boundary. Pointer authority and extent, callback isolation, partition disjointness, and handle validity and cleanup still require proof. |
| Trusted Hue exports require a frame | Verify the Hue body and infer its footprint. The whole-object raw caller contract still establishes memory authority. Native entry rejects unknown or nonlocal effects, allocation, release, mutable statics, and foreign dependence. |
| Async frames cap the task body and child polls | Generated checked code infers poll effects. Timer expressions still need a compiler-checked proof of no external or heap effects. Inline tasks capture scalars. Hosted pending work retains its private buffer and handle until completion and cleanup. Cancellation alone discharges neither. |
| Proof-only declarations reject runtime effects, and generated bodies can carry their own safety checks | Specification functions and named proofs still use purity and definedness checks. Macro-generated bodies pass through the same checker as handwritten code. |
| Footprints are part of caller proof reuse | The cache compares the summaries used by reached calls and rechecks dependent proofs when those effects change. |

See [effects in checked Hue](WRITE_FRAMES.md), [foreign metadata](FFI.md), and [async checkpoints and lifetime](ASYNC.md).
