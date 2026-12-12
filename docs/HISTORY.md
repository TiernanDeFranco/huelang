# Hue development history

Hue grew out of work on Perro. Slow Rust builds prompted a search for faster iteration with C-style control and compiler-checked safety. Hue checks the invariants behind memory operations rather than requiring exclusive borrowing as a blanket rule. The first compiler was written in Rust.

This Git history was reconstructed before publication. Commit timestamps record the reconstruction, not the original development dates. Early scaffold and parser commits recover individual source writes. The December 3 frontend is the first complete source snapshot recovered.

| Date (Pacific, 2026) | Milestone |
| --- | --- |
| Dec 3 | Initial crate, lexer/parser, module resolution, typed IR and the static memory checker. The archived frontend also has contracts, macros, compile-time evaluation and Hue-source std. |
| Dec 3–4 | Records, explicit allocation, generics, and shared handles. C ABI declarations and header work began in the frontend before native linking. |
| Dec 8 | First checked Hue to C11 to native Windows executable. The original emitter module is archived in commit b59071c, but the complete first-C checkout was not recovered. |
| Dec 9 | Cranelift added direct object generation alongside C. Inline C, header imports and callbacks advanced. |
| Dec 9–10 | Native I/O and compression, heap-free growable scratch, allocators, C ABI exports and native libraries. |
| Dec 10–11 | Filesystem modules, root project manifest, parallel package builds, scoped workers, async tasks and freestanding QEMU firmware. Foreign trust boundaries became explicit. |
| Dec 11–12 | Simpler proof clauses, C-compatible representation, multi-target .huelib packages, and separate Cosmopolitan bundling. Verified Windows and WSL Linux paths do not imply arbitrary platform or macOS runtime support. |
| Dec 12 | Pure calls and wrappers preserve checked two-input addition and subtraction guarantees without loosening overflow, alias or foreign-trust checks. |

Where full historical checkouts were unavailable, milestones are documented rather than simulated.
