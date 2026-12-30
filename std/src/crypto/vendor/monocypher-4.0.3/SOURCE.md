# Monocypher 4.0.3

Vendored source obtained from https://monocypher.org/download/monocypher-4.0.3.tar.gz
and checked against the publisher's SHA-512 checksum:
`40904ada5c7ee4f7741733e38b69a30a4b0561cbffba5ffe7c2dce16136d540251ec0d9056ff606510d3b5b708fb8a40db7e0870d4a0b2dc17ba2bfb880f8965`.

The source and header files are unmodified bytes from the release.
Dual BSD-2-Clause OR CC0-1.0 license; see LICENCE.md. Hue uses the
CC0 option and preserves the original license and notices.
Generated hue_prefix.h namespaces the public C symbols so another
Monocypher version in a user project does not collide.

Version 4.0.2 (already in PerroC) has a documented compiler-dependent
public-key timing issue corrected in 4.0.3. 4.0.3 still documents
a return-value timing issue on comparison functions under certain compiler
settings and an Argon2 wipe issue beyond 32 GiB. Do not expose raw primitives
without API constraints and actual tests.
https://monocypher.org/bugs

The optional `monocypher-ed25519.c` and `.h` are also byte-exact files
from the same checked tarball (`src/optional/`). SHA256:
`60fce3578fb00b00da96490653d993c4cb427b1e1be38183285c66e04d22cc18`
and `abc4fad381879f5c29176ebe014b9189956b3dfe0a3e36459b6990bc57212380`.
The prefix list covers both public headers.
