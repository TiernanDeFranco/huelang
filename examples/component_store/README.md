# Two dense rows and a sparse lookup

The store maps a persistent player to a live row. Entity 11 occupies row 0
and entity 7 occupies row 1 initially. Removing 11 moves the last entity and
its score into row 0, repairs the sparse entry, and shrinks both live counts.

The checker composes the two length bounds with the outer equality and the
strict bound on the player slot. This proves the score access for any allowed
store. Fixed arrays start fully initialized. Slots beyond the live count
remain initialized but logically inactive.

This is one sparse entry, with a fixed two-entity removal contract. It proves
the scalar relationships. The runtime example separately tests the moved
tag and score. There is no general quantified proof that every possible entity
maps back to itself.

Run `hue verify examples/component_store` and `hue run examples/component_store`.
