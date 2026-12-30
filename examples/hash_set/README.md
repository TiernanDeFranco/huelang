# Verified UTF-8 HashSet

`HashSet::new()` infers the set type, `try_insert@(key)` reports success even for duplicates, `contains(key)` is membership and `remove(key)` returns a bool. `len()` reports the exact number of keys. Keys may include embedded NUL or valid non-ASCII UTF-8. The native implementation reuses the map's allocation and lifetime contracts and stores a private Boolean; source typing prevents treating the set as a value map.

The test exercises duplicate insertion with allocation refused, refused nonempty new key, existing spare-bucket empty insertion, removal, ownership transfer and UTF-8. `benchmarks/systems/hash_set_oracle.py` compares 640 operations against Python's set in C and Cranelift, development and release.
