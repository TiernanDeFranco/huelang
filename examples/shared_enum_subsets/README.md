A direct shared reference to a concrete, closed Copy subset retains the
original parent's representation. Borrow a named subset local, pass it to a
direct independently verified read-only scalar helper, or reborrow the same
exact shared type. Explicitly reading *p copies the value as usual. A fresh
test after a legal local retag observes the current tag; the earlier tag proof
does not survive. References cannot reinterpret wider parent or exact variant
pointers, escape, cross FFI/generic/trait/indirect interfaces, or be stored in
containers. Mutable/raw references and owning subset references remain unsupported.
