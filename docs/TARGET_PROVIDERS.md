# Target providers

A provider is a named, target-independent namespace of function signatures, not a struct, trait receiver or runtime value. Select exactly one whole implementation for the current target.

```hue
pub provider Leaderboard {
    fn submit(score: u64) -> bool;
}

#[target(Windows, Linux, MacOS)]
impl Leaderboard {
    fn submit(score: u64) -> bool { score > 0 }
}

#[target(Switch)]
impl Leaderboard {
    fn submit(score: u64) -> bool { score > 0 }
}

fn main() -> i32 {
    if Leaderboard::submit(42) { 0 } else { 1 }
}
```

These are illustrative, pure mock implementations, not Steam/Nintendo SDK calls. A provider function is selected by the compiler and lowers to an ordinary verified function call: no `self`, nominal implementation struct, allocation, cast, function pointer table or dynamic target test. `#[target(Windows, Linux, MacOS)]` selects any of the listed targets; nested target blocks intersect. Explicit target selection is required for provider implementations. Two active implementations of the same capability are rejected even if unused. The selected implementation must define exactly the declared functions, with identical canonical parameter and return types and the same allocation marker.

A provider name and its function aliases may be imported even if no implementation is selected; a function call or function-value reference requires the selected implementation. Missing or incompatible implementations cannot reach native code. All authored functions still go through ordinary semantic verification. Unreachable selected methods need not be emitted as native code.

## Target registration

Named custom targets use the exact manifest name, a PascalCase source identifier of up to 64 characters. They are independent of the ABI and OS. For example `name = "Switch"` with `os = "none"` makes `#[target(Switch)]` active, but does not enable any particular console SDK or prove its ABI. An unselected named target is inactive on ordinary Windows/Linux/macOS; it can remain in a portable source file. Built-in OS names retain their existing meaning. If a custom manifest also selects a built-in OS, both corresponding selectors may be active, so overlapping providers are diagnosed. Name identity participates in the source projection cache.

Existing external target `[modules]` registration makes explicitly selected adapter roots available to the resolver. The provider implementation can live in the declaring source package, entry project, or a registered target module, not in an arbitrary unrelated dependency. If using a provider declared in another source module, just import its capability symbol. The implementation does not need a nominal target or receiver type. A target-specific implementation source may use trusted FFI with reviewed memory and effect contracts; the normal Hue function and verification pipeline still applies.

Dedicated registered native adapter roots that contain selected providers use the same lazy C import behavior as the std library: C units imported using `use C` are included for reachable reviewed foreign calls, not just because a provider capability was declared or imported. Regular project module C imports are unchanged, and globally listed target `toolchain.sources`/libraries retain existing explicit build behavior. Registered source module paths and actively projected C import paths must exist at resolution time, even if no function ultimately needs linkage; guard unavailable SDK files at source/module selection. No SDK compilation occurs merely because the unused provider has a present native source import. Cross-module SDK adapter dependencies should be represented by explicit FFI references.

## Scope of first slice

- Concrete synchronous function signatures and ordinary verified implementations.
- Canonical type and allocation-marker matching; no custom associated types, provider generics, dynamic representation or provider-as-type.
- Provider declaration contracts and implementation req/ens, cost, permission clauses are deliberately rejected until verified interface contract substitution exists. The normal implementation body and any reviewed FFI calls are still fully checked. A future provider-associated type can implement traits; the provider itself cannot.
- Source package support only; no new separately compiled .huelib provider ABI.
- General capability namespaces are independent of standard-library availability. This feature does not itself create std::fs::FileSystem or std::thread providers. Those require a complete verified native adapter with opaque typed resource ownership, error semantics, synchronization and allocator contracts. The previous native-thread provider ABI is a concrete candidate backend. Default target allocation providers are distinct from explicit allocator objects/functions chosen by the developer. FileHandle must carry actual type/lifetime and release guarantees before the standard FS interface is migrated. External profiles still require the hosted driver model, not arbitrary freestanding console support.
