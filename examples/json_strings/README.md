# JSON strings in caller storage

Use `std::json::strings::decode` on a quoted JSON string of at most 4096 bytes.
On success, read the first `bytes` output bytes. On `CapacityExceeded`, use
`bytes` as the required capacity. Rejected input leaves the destination intact.
The example checks the entire destination, including the unused tail.

Unicode escapes and surrogate pairs use `std::unicode::encode`. It returns
`None` for surrogate code points and values above U+10FFFF. For a valid
scalar, only `bytes[0..used]` contains the encoding. The existing
`std::string::utf8::{Encoding,encode}` imports remain available.

Run `hue verify examples/json_strings --deny-trust --deny-unchecked`.
Run `python scripts/test_json_strings_native.py PATH_TO_HUE --seed 719`
with a compiler using this std. Python supplies reference values through
strict UTF-8 decoding, JSON parsing and strict UTF-8 encoding. The generator
mutates and truncates escapes and checks exact and short output buffers on
both release backends. Use `--repeats 0` for verification alone.
