# Public standard library API consolidation (Dec 29)

Design rule: public names describe semantics, not implementation or primitive width. Prefer generic types, static dispatch, automatic specialization and ordinary methods. Keep genuine distinctions (fixed vs growable, owning vs borrowed, ordered vs unordered, endianness, encoding, SIMD lane count, platform-specific capabilities). Never add a fake generic alias over a restricted implementation. Compatibility names stay temporarily until equivalent generic behavior exists; move experiments into test/benchmark support once migrated.

## Array-first API (Dec 30)

Ordinary programs should learn the language's array types, not a family of vector wrappers:

| Need | Use |
|---|---|
| Fixed inline storage with exactly N elements | `[T; N]` |
| Growable local, no heap | `[T]` |
| Growable local with explicit hard limit | `[T] = data_stack(N)` |
| View existing initialized storage | `&[T]` / `&mut [T]` |
| Transferable growable heap owner | `@[T]` |

```hue
let mut values: [i32] = data_stack(2);
values.push(7);
values.push(9);
let mut view = values[0..values.len()];
view[0] = 13;
```

`FixedVec` and `InlineVec` currently duplicate almost every sequence operation. The only material difference is their storage invariant: `FixedVec` eagerly initializes all N elements and can be constructed/returned as an ordinary record, whereas `InlineVec` initializes just its live prefix in place. The built-in data stack already covers bounded *local* sequences, so neither wrapper should be the default. Keep a single embedded bounded collection only if the compiler can support the required record lifetime and initialization semantics; do not introduce Buffer/Vec aliases or additional types for the same concept. Existing wrappers remain compatibility APIs while this transition is verified. The current compiler rejects returning/constructing an initialized-prefix record via the ordinary constructor path (HUE-T049); retiring the eager wrapper before that gap is fixed would remove a real capability. The final migration should make an in-place prefix constructor ergonomic, migrate library consumers/tests, then remove the duplicate export rather than preserve an alias indefinitely.

For associative containers, the public semantic choices are Map, Set, fixed-capacity variants where heapless storage matters, and SlotMap where generation-stable handles are required. String-only HashMap/HashSet are transitional until generic Map/Set can safely represent owned UTF-8 and owning payloads. Primitive-specialized map prototypes are implementation/testing details, never front-page API.

| Area | Current issue | Target public API |
|---|---|---|
| collections | Map<K,V> (Copy key/value, transactional growable path), string-only HashMap<V>/HashSet, FixedU64Map and DenseFixedU64Map experiments, FixedVec vs InlineVec, i32x4 slots | Map<K,V>, Set<K>, FixedMap<K,V;N>, FixedSet<K;N>, FixedVec<T;N>, SlotMap<T;N>; dense columns and index tables internal. Support user-defined hash/equality, owner cleanup, fallible growth, stale views and freestanding storage. |
| array, clone, memory, option, result | primitive-specific tutorial helpers alongside generics; duplicate reserved Allocator trait | Normal slice operations, generic copy/replace, Option/Result language operators; remove duplicate public helpers after migration, real allocator trait under alloc. |
| primitive, math, bits, random | min_i32 etc, duplicated Vec2i/IVec2, scalar vector types | generic comparison/numeric traits, Vec/Mat families with type/dimension; established vector names can remain convenient aliases, explicit numeric PRNG algorithm names meaningful. |
| string, path, fmt, serialize, json | InlineString32, compact helpers, Path placeholder, typed formatting/parsers | String (growable), InlineString<N> (fixed), CompactString (SSO when explicit semantics matter), Path/PathBuf, generic parse/display/serialize; retain UTF-8 and format distinctions. |
| iter, marker, ops, proof, syntax | iterator item is generic parameter rather than associated type; compiler syntax types intentionally distinct | Iterator::Item / IntoIterator::Iter when fully supported, generic adapters, stable proof/AST primitives with no duplicate type-specific names. |
| alloc | tiny bounded arena/pool prototypes and reserved ownership ABI; two Allocator traits | generic allocator/provider contracts, explicit stack/arena/pool storage; no accidental hidden allocation or forced heap. |
| io, fs, net, os, process, dylib | numeric status conventions, raw handle aliases, duplicated IPv4/IPv6 socket type families, width-specific wire codecs | Reader/Writer traits and Result, typed handles, SocketAddr/IpAddr, platform details behind capabilities. Endianness and wire width are real semantic differences; generic read/write with explicit type and endian where supported. |
| parallel, thread, task | join_u64, map_u64, reduce_u64, start_u64, channel_u64 | generic join<A,B>, map<T,U>, reduce<T>, Channel<T>, Thread<T> with typed tasks, actual Send/share semantics and verified lifetime/FFI boundary. Do not cast generic owners to u64. |
| time | Duration/Instant/UnixTime are meaningfully distinct | retain type distinctions; ergonomic constructors and arithmetic. |
| compress | codecs and buffers have different format contracts | keep codec names (zstd, deflate, lz4, rle), unify common Result/stream/buffer APIs; no width names just for kernel specialization. |
| simd | already generic Simd<T;N>, Mask<T;N> | keep, automatic vectorization independent of API; private target lowering, no manual CPU dispatch by default. |
| ffi | C integer/float names map actual ABI | retain ABI-specific types; distinguish intentional interoperability from general-purpose APIs. |
| window, render (active other checkout) | enum modes encoded as raw u32, handles alias u32, native provider modules | strongly typed inputs/resources/state, portable window and renderer API, backend provider implementation internal; preserve C ABI bridge and target capabilities. No fake universal support. |

First verified migration: std::collections::{FixedVec,InlineVec}, std::string::InlineString root reexports, generic array::len/last_index, memory::read/release and option::or/is_some. Existing generic surface example tests custom record, u16, u32 and inline text: 112 verified functions, both native C and Cranelift release return 0. CompactString reexport circular import is a real module-resolution blocker, so leave nested until fixed. Do not expose specialized map names as the default. Generic comparison operators on T:Copy fail HUE-T006 and numeric conversion T->u64 fails HUE-T004. `impl<K:Key> ...` currently parser rejects; generic function trait bounds support only one type parameter, so generalized bounded impl and multi-param trait solving are the genuine prerequisites for generic Map methods. No duplicate specialized maps. Dynamic slot search generic proof hit HUE-M091, don't fake completion. Focus first on compiler generic bounds and Map<K,V> after Steam asset work; retain experiment tests during migration.

12:40 PT update: verified mixed receiver + independent Copy type parameters in ordinary functions, e.g. `select<K:Key,V:Copy>(key:&K,value:V)->Option<V>` and nested generic Packet<V,W>. Both native backends and profiles pass; see examples/generic_keyed_payload. Remaining map prerequisites are bounded inherent implementations, multiple independently trait-bound types, generic key methods and ownership; no fake Map alias. Inferred associated outputs with additional independent Copy parameters are deliberately rejected until inference is implemented.

12:45 PT: `std::collections::MapKey` and `std::collections::key::{hash,equal}` provide the actual statically dispatched generic hash/equality policy (integer, Boolean, character and user-defined keys). Hash collisions still require equality; compiler checks memory/effect contracts, not arbitrary equivalence laws. Native examples and an independent scalar oracle pass C and Cranelift; no binary growth when policy is unused on generic_std_surface. This is the key contract for the actual general Map, not an alias or substitute for it.

13:23 PT: Verified internal generic arbitrary-capacity probe candidate (examples/generic_map_probe) using MapKey and bounded leaf scans; 76 collision/tombstone/corruption cases match independent oracle on both backends and profiles. It is deliberately not a public Map or substitute for the remaining bounded inherent/ownership work. Recursion is transitional until generalized iterative induction. No new width-specific public names.

14:33 PT: generic internal column lookup/update now exercises independent `K:MapKey` and `V:Copy`, including user-defined record payload. `find_index` followed by a single writable payload operation is verified; one combined writer with four independently read views still rejects HUE-M090. Invalid index/tag, missing key and lookup column mismatch return None; 78-case independent oracle checks every column after replacement. This does not expose a public Map or claim structural invariants, growth or ownership. Bounded inherent method compiler work remains blocked by disk headroom.

14:50 PT: compiler now projects a bound witness from one direct nominal-record generic argument, e.g. `fn select<K:Key,V:Copy>(pair:&Pair<K,V>)->Option<V>`; reversed argument ordering is tested. It validates the whole nominal first parameter and preserves independent Copy argument inference, with no runtime witness table. Full native C/Cranelift dev/release, six focused and nine broader trait tests passed (one existing packaged-only test ignored); generic map oracle still proves all 7466 obligations. Bounded inherent methods remain the next step, not yet claimed.

21:29 PT: real bounded ordinary-record inherent instance methods now work with `impl<K:MapKey,V:Copy> Entry<K,V>`; exact static witness selection from nominal receiver argument (including reversed order), Copy payload and single-writer mutation. Native all four Windows profiles, 58/198 proof audit and cross-package/warm negatives passed. Bound associated constructors and capacity+interface-bounded impls explicitly remain unsupported; generic Map structural insertion/removal and owning storage remain unfinished. No width-specific public map added.

21:33 PT: explicit bounded associated constructors and zero-runtime-argument calls also verified. The type selector supplies the statically selected key trait witness, including reversed nominal receiver argument order and generic forwarding. No dynamic dispatch; 102 functions/213 proof obligations, all four native profiles and cross-package/warm negatives pass. Capacity-bound generic records and owning Map structural mutation remain the next prerequisites.

22:10 PT: actual `std::collections::FixedMap<K,V;N>` now uses dense, contiguous
key and value columns and separate bucket indices. Both K (for this initial
inline version) and V must be Copy, with a statically selected `K:MapKey`.
`new(empty_key, empty_value)` supplies valid inactive storage until the generic
owned/partially initialized collection work lands. Supports insert/update,
lookup, contains, remove with dense compaction, live prefix key/value views,
clear, capacity and size. No runtime vtable, heap or public primitive-width
specialization. Constant-hash custom record keys and custom payloads, full
capacity, replacement, tombstone reuse, exact u64 primitive keys and views ran
on C and Cranelift in both profiles. At that milestone the growable map was still a placeholder; the update below records the subsequently verified implementation.

Dec 30: `std::collections::map::Map<K,V>` owns real dense key/value columns, supports custom Copy keys, explicit fallible growth, removal, and zero-copy live views. The transaction returns the owner and success instead of mutating through an unsupported owning record ref. It is a nested module rather than an eager root reexport: measured fixed-only check avoids roughly 10s of generic rehash verification. Remaining work: ordinary mutable-owner methods, lazy root reexports, arbitrary owning K/V, and benchmarks.

05:08 PT: refactored rehash as private closed owning methods, eliminating eagerly verified trait-bound free helpers for every key type. Verified a concrete custom-key map in 0.55s versus 10.6s previously. Fixed-only program with root Map reexport now verifies in 17.5ms rather than 10.3s. Root `std::collections::{Map,MapChange,MapRemoved}` is now a genuine reexport of the same generic type; the nested module remains valid.

Dec 30: InlineString<N> now implements ordinary generic MapKey for every supported
capacity. The compiler selects it from a concrete bound collection constructor,
including a type alias, without a manual witness or special map name. Hashing
uses exactly the occupied UTF-8 bytes and equality compares content; unused
padding and allocation identity play no part. Map and Set use explicit growable
storage; FixedMap and FixedSet can use these keys and derived record keys
without heap allocation. The implementation is colocated with InlineString:
a numeric-only Map still resolves the same 300 functions and 251 proofs as
before. Native C/Cranelift development and release fixtures cover Unicode,
empty keys, duplicate updates, dense removal, derived records and exact
capacity mismatch rejection. Freestanding fixed-key firmware emission proves
no heap or native dependencies. This is deterministic noncryptographic hashing.


InlineString<N>::as_bytes() and explicit #inline_string records return a read-only, zero-copy slice of the initialized bytes, including embedded NUL and UTF-8 bytes. The caller observes only the captured prefix, not unused capacity. An inconsistent explicitly authored length beyond capacity yields an empty slice; the verified caller-relative descriptor tracks real backing and lifetime. No heap allocation or UTF-8 revalidation is needed for the byte view.

`FixedVec<T;N>::as_slice()` and `InlineVec<T;N>::as_slice()` provide a read-only zero-copy view of the initialized prefix, with exact captured length. Both also provide `as_mut_slice()` for direct writable access to that same validated prefix; the compiler proves the caller-backed lifetime and preserves the original write permission. No heap allocation or element copy. For now writable slice returns are limited to an exact inline field of a single unchanged mutable record parameter; returning an owning array view or a view into a local is rejected. The non-owning view sees later writes into its original live backing, and logical clear/truncate does not change the existing descriptor. Native and freestanding examples exercise records and reject access beyond the captured length.
