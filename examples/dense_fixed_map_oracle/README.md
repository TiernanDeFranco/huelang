# Dense fixed map oracle

Independent seeded 384-operation insertion/remove/update sequence at capacities
1, 3, 7, 64. At 48 checkpoints, compare live count and dense value sum to a
Python dictionary. At small capacities also compare each dense key/value against
normal lookup and reject duplicate keys. The prior fixed map's full-table,
large-capacity collision, arbitrary nested Copy value, and general oracle
fixtures were separately run against this implementation. C and Cranelift
release builds both pass with no local trust or unchecked operations.

Updated: the independent oracle now scans actual zero-copy values() and keys()
slices. The fixed map stores initialized backing arrays; a view captures the
length when created and aliases the same storage, so reacquire after mutation
to get the new live prefix. Generic direct read-only record projection now
preserves caller provenance and exact field-derived slice length. Native
C/Cranelift release oracle both passed; no local trust/unchecked operations.
