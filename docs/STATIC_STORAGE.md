# Verified static storage

Module items can declare initialized process-lifetime scalar storage with `static NAME: T = expression;` or `static mut name: T = expression;`. A declaration may be `pkg` or `export`. Module visibility and `use` aliases resolve to the same identity as the defining module. The native C and Cranelift backends emit one object per reachable static. Scalar statics need no destructor or runtime initializer.

```hue
static mut counter: u32 = 0;

fn increment()
    req: [counter < 4294967295]
    ens: [counter == old(counter) + 1]
{
    counter += 1;
}

fn main() {
    increment();
    increment();
    #assert[counter == 2];
}
```

The initial subset includes built-in integers, `bool`, and `char`. Initializers use matching literals, checked integer arithmetic, Boolean negation, or references to visible immutable statics of the same type. Initialization does not depend on declaration order. Cycles, overflow, zero divisors, mutable dependencies, and unsupported expressions fail during type checking. A mutable value starts at its initializer in the entry file's `main` function and is unknown at an ordinary function entry. In projects with mutable static storage, the entry function is reserved as the once-per-process entry point and cannot be called or captured as a function value.

Reads and writes require the corresponding declared permission if a function has a `perm` list. Both are needed for a compound operation. Proof expressions have no runtime access effects. `old(name)` in postconditions observes the entry value. A completed callee reports its static reads and writes. Calls preserve facts about other statics. For a write, the checker imports a proved whole-scalar equality to a literal, the old value, or an exact increment or decrement of that value. Otherwise the written value becomes unknown. Calls without a usable static summary invalidate mutable facts conservatively. Diagnostics can name the accessed static, call origin, and missing permissions. `hue verify --json` exposes canonical names in `static_effects`.

The supported accesses are direct. Taking addresses, declaring owning or aggregate statics, moving static data out, and using mutable statics in concrete compile-time execution are outside this subset. Foreign contracts cannot name these objects, and checked C callbacks with static effects are ineligible. Sequential accesses require no locks or runtime validity metadata. FFI code remains responsible for honoring its declared effects. General cross-thread access needs a synchronization and publication model.

In-memory type and proof caches track resolved static dependencies. Changes to initializer values or aliases invalidate affected work; unrelated functions can keep their cached bodies. Persistent proof snapshots are skipped in static-bearing projects until the disk representation includes the verified static footprints.
