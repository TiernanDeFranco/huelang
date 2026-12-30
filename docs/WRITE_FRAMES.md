# Inferred memory effects

```hue
struct Hud { score: u32, shots_left: u32 }

fn set_score(hud: &mut Hud, score: u32) {
    hud.score = score;
}

fn update_hud(hud: &mut Hud, score: u32) {
    set_score(hud, score);
}

fn example() {
    let mut hud = Hud { score: 0, shots_left: 3 };
    update_hud(&mut hud, 10);
    #[assert(hud.shots_left == 3)];
}
```

The verifier records the store to `hud.score` and maps it through `update_hud`. If `set_score` writes `shots_left` too, the changed footprint invalidates the dependent call proof. Even a write followed by restoring the entry value appears in the footprint. Use `ens` for an observable guarantee on return.

The checker preserves exact record-field and element effects when it can prove the projection. Through a slice argument it maps exact indices and bounded offsets back to the backing allocation. At a modular call boundary an unresolved index can widen to the containing slice or array. Callers reuse completed summaries across modules and packages. An unknown effect widens the affected storage. A missing summary cannot justify retaining facts about storage that an opaque call may change.

`hue verify --json` reports `read_footprint`, `write_footprint`, `static_effects` and resource effects. Footprint paths identify a zero-based parameter slot and field or element projections. An empty projection denotes the whole pointee. `unknown: true` denotes effects the checker could not bound. Trusted foreign declarations report their audited metadata as `foreign_effects`. Ordinary native-handle wrappers may use an explicit, compiler-checked `effects` ceiling and report it as `checked_effects`, including named closing protocols in the audit. The allocation entry is derived from `@fn`, never required twice in a declaration; explicit legacy `Alloc` on `@fn` is accepted. This does not change normal inferred footprints or introduce Rust-style borrowing for ordinary references. See the [canonical signature conventions](CONTRACTS.md#canonical-signature-conventions).

For a dynamic slice index, [`WritesOnly`](CONTRACTS.md#slice-write-limits)
can refine a broad inferred effect. For example, `WritesOnly(items, i)`
on a verified helper called with `rows[1..4]` and `i = 1` allows changes
to `rows[2]`. The caller retains known values for rows 1 and 3. The
generic helper's `write_footprint` still reports the containing slice.
Read `verified_ensures` alongside it. A limit in `conditional_ensures`
does not justify preserving those cells. Widening the clause invalidates
callers that relied on it.

For [inline prefixes](CONTRACTS.md#initialized-record-fields), project the
limit onto just the declared array field. A write to the length remains a
separate effect. Removing a row can preserve a different row even when
the length changes. An append may overwrite an element visible in a view
retained across truncation. Use the original physical position when
checking such a view. With [paired columns](RECORD_INVARIANTS.md#paired-columns),
both the child field and its array field must match. A store to the
other child at the same row has its own limit. A whole or unknown write
cannot qualify as a disjoint sibling.

See the [authority and migration audit](PERMISSIONS.md).
