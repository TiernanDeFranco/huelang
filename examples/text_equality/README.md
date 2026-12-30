# Allocation-free validated text equality

Compare borrowed UTF-8 text with `==` and `!=` by byte content, not pointer identity. Both backends guard the length before calling `memcmp`. Empty text does not dereference its backing. CompactString can compare `a.as_string() == b.as_string()`, `a.equals(&b)`, or `a.equals_text(text)` without a further allocation or moving either owner. Inline view conversion retains its current validation; equality itself does not repeat it. This does not normalize Unicode or equate distinct Unicode byte sequences.

`hue verify examples/text_equality/main.hue --deny-trust --deny-unchecked`, then build/run both `--backend c` and `--backend cranelift`, dev and release.
