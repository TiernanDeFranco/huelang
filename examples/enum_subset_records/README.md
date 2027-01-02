# Enum subset record and array values

Copy enum subsets can be used as direct fields of concrete ordinary structs and fixed array elements, including inferred arrays and checked dynamic indices. The existing original parent tag and payload layout is used.

A concrete ordinary struct may contain one direct owning subset field and self-contained Copy metadata. Whole-record forwarding, destruction, and consuming extraction of its sole owning field reuse the existing owner transfer rules. Copy sibling fields may be read before direct extraction; destructuring reads them before moving the owner.

Reference/raw/FFI exposure, nested owning wrapper containers, multiple owners in the containing record, generic owner subset records, heap boxing, owning arrays and in-place owner field replacement remain unsupported.

Run the examples:

    hue run copy.hue
    hue run owner.hue

The owning allocation oracle in tests/enum_subset_records.rs checks the generated C and Cranelift program against exact allocation, refusal and free counts on supported native backends.