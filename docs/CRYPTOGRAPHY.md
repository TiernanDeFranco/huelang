# Cryptography: initial provider-backed API and audit

`std::crypto` is a hosted standard-library module. Algorithm names identify
wire-compatible standards, not specialized integer or storage types. The
initial surface is intentionally small. Cryptographic correctness and
memory safety are separate from cryptographic security, side channels,
protocol design, or an external certification.

```hue
use std::crypto::{fill,sha256,hmac_sha256,verify_hmac_sha256};

@fn example()->bool {
    let zero:u8=0;
    let mut nonce:[u8;32]=[zero;32];
    if !fill@(&mut nonce){return false;}
    let msg:[u8;3]=[97,98,99];
    let digest=sha256@(&msg);
    digest!=None
}
```

- `fill@(&mut [u8]) -> bool`: system entropy only, no time/PRNG fallback.
  Empty succeeds, all output bytes are written on success, provider failure
  clears the full buffer. Callers must check the Boolean. The OS may block or
  allocate. This is not an arbitrary type initializer.
- `sha256@(&[u8]) -> Option<[u8;32]>`: SHA-256 digest; no truncation, no
  password hashing. Provider failures are explicit.
- `hmac_sha256@(&[u8], &[u8]) -> Option<[u8;32]>`: HMAC-SHA-256 with
  caller-owned key and message, including an empty key for standardized
  interoperability. Security-sensitive callers should use sufficiently
  random keys; the API cannot prove entropy of user-chosen keys.
- `verify_hmac_sha256@(&[u8], &[u8], &[u8;32]) -> Option<bool>`: full tag
  validation with fixed-length comparison. None is provider failure, false
  is mismatch. Avoid ordinary equality on secret authentication tags.
- All crypto calls acknowledge a possible native provider allocation with
  `@fn` even though Hue supplies fixed local/caller buffers. HMAC keys and
  caller buffers are not implicitly erased. Temporary digest buffer is
  wiped with volatile writes.

## Providers and actual validation

| Platform | Random | SHA-256/HMAC | Validation |
|---|---|---|---|
| Windows | BCryptGenRandom, system-preferred RNG | CNG BCrypt algorithm/hash handles, qualified SHA256/HMAC provider | Native Windows C and Cranelift debug/release passed |
| Linux | getrandom, blocking until seeded, exact chunk loop incl. EINTR | link system OpenSSL libcrypto EVP_Digest/HMAC | Source implementation, native execution not verified here |
| macOS (Apple Silicon) | Security.framework SecRandomCopyBytes | CommonCrypto | Native C development/release passed; Cranelift ARM unsupported |
| Other | no provider; explicit failure | no provider; explicit failure | Unsupported |
| Freestanding | import rejected | import rejected | Verified compile-time capability refusal |

Only the reached provider module adds its native dependency. Windows PE
import table confirms bcrypt.dll appears in reached programs and not in
unused-import releases. Hosted Linux hash builds require libcrypto headers
and library; no dependency on it for randomness-only builds. Windows hashes
use provider-allocated hash objects with paired destruction and algorithm
handle close; status is checked, temporary digest copied only on successful
completion. Large inputs are chunked for ULONG-based providers. No bespoke
cipher or cryptographic hash implementation is substituted.

Provider API references:
- Microsoft CNG: https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptgenrandom
- Microsoft CNG hashing: https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptcreatehash
- Linux getrandom: https://man7.org/linux/man-pages/man2/getrandom.2.html
- Apple SecRandomCopyBytes: https://developer.apple.com/documentation/security/secrandomcopybytes(_:_:_:)
- RFC 4231 HMAC test vectors: https://www.rfc-editor.org/rfc/rfc4231.html
- NIST SHA vectors: https://csrc.nist.gov/Projects/Cryptographic-Algorithm-Validation-Program/Secure-Hashing

## Audit, Dec 29, 20:00 PT

- Independent Python hashlib/hmac oracle generates 14 SHA256 cases,
  16 HMAC known-answer/positive tag cases, 32 one-byte tag differences
  (all positions), an input/key alias case, and native RNG sub-slice
  sentinel check. The NIST abc and RFC4231 cases 1/2 digests are explicitly
  cross-checked. All 64 checks executed on Windows in four native builds.
- `native_failure.c`: deterministic chunk provider failures on first,
  middle and last chunk; the production wrapper clears every targeted byte
  and preserves outer sentinels. Zero length, null input, partial final
  chunk, invalid hash capacity, null data, oversized Windows HMAC key
  rejection and unchanged outputs checked. Test seam is compile-time only.
- Strict Windows Clang C11 -Wall -Wextra -Werror: provider and fault injection
  source compile. Optimized native Windows x64 HMAC compare loop uses XOR,
  OR, fixed public counter and final setcc; no memcmp or per-byte early
  exit. Digest wipe remains explicit in native assembly. This is an
  instruction review for that target/build, not a universal timing proof.
- Hue verification report: 74 functions, 73 conditional, 4 foreign
  boundaries, 373 conditional and 5 independently proven obligations,
  zero unresolved obligations, no unchecked accesses, no terminating
  checks. `--deny-unchecked` accepts; `--deny-trust` rejects. The native
  provider is part of the explicit trusted computing base. Correct test
  outputs do not imply NIST/CAVP/FIPS validation or cryptographic security
  proof; no certification is claimed.
- API gaps: streaming hash/MAC with scoped contexts; SHA-512/SHA-3 where
  supported; HKDF with RFC5869 tests; AES-GCM and ChaCha20-Poly1305 with
  typed nonces/tags, non-reuse guidance, ciphertext and tag rejection with
  no unauthenticated plaintext published; keypair/signature/key-agreement
  provider and key lifetime/zeroization contracts. Avoid legacy/insecure
  algorithms, ad-hoc encryption, default static keys/nonces, raw password
  hashing, or silently falling back between incompatible providers.

## HKDF-SHA-256 (20:09 PT)

RFC 5869 extract and expand share the SHA-256/HMAC provider. Extract
returns a 32-byte pseudorandom key from salt and initial key material.
Expand takes that PRK, caller-supplied domain-specific info (0..1024 bytes,
portable provider limit), and disjoint caller-owned output of 0..8160 bytes.
Unexpected PRK length, excessive info or output, or provider failure returns
false and leaves output untouched. The temporary derived bytes are wiped.
Windows uses the CNG HKDF algorithm and handles directly, with documented
HKDF property identifiers available even if the minimum-target header hides
them. Linux uses OpenSSL EVP_PKEY HKDF expand-only; macOS source composes
CommonCrypto HMAC per RFC 5869. Native Apple C tests now verify both
normal vectors and the 8,160-byte maximum; Linux remains unverified.

15 independent positive extract/expand cases (including RFC 5869 cases
1–3 and 0,1,31,32,33,64,65,256,4093,4094 byte outputs) plus four refusals
pass all four native Windows profiles. Fixed inline arrays cap at 4096;
the separate strict native C test checks 8159 and 8160 bytes against
independent full-output SHA256 digests, rejects 8161 and verifies sentinel
and failure preservation. No unchecked or unresolved proof obligations;
provider contract remains trusted. Reference: https://www.rfc-editor.org/rfc/rfc5869.html
and https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptkeyderivation .

## AES-256-GCM authenticated encryption (20:15 PT)

Import `std::crypto::aead`. Explicitly acquire the native key handle from
exactly 32 key bytes and close it once. GcmNonce contains exactly 12 bytes:
caller must never reuse a nonce with the same key, including across restarts
or separately imported copies of the same key. For repeated encryption,
maintain a unique nonce strategy appropriate to the application/protocol.
No claim that automated nonce uniqueness is verified. Public test vectors
intentionally use fixed public values for reproducibility, not for production.

```hue
use std::crypto::aead::{GcmNonce,aes256_gcm_key,aes256_gcm_close,
    aes256_gcm_seal,aes256_gcm_open};
```

Seal requires exactly plaintext length + 16 bytes of disjoint output;
the last 16 bytes are the authentication tag. Open requires complete
ciphertext/tag and an output slice of precisely ciphertext length minus 16.
AAD is authenticated without encryption. Both operations fail without
touching output on invalid lengths, allocation or provider error;
decryption uses a separate native scratch allocation, authenticates
before copying plaintext, and clears scratch on every path. The native
handle is exclusive to its checked callback/caller scope; closing destroys
the provider key and wipes the wrapper. The original caller-owned input
key remains its responsibility to erase. Windows CNG creates an AES key
with GCM chaining, uses full 16-byte tags and does not enable padding.
Linux uses OpenSSL EVP GCM; its final authentication result is checked
before any copy. macOS and other platforms currently fail to acquire the
AES-GCM key; no fake or insecure fallback. Linux source still unexecuted.
The actual Apple C runtime test verifies null acquisition and both native
seal/open refusal paths leave all output and adjacent sentinels unchanged.
The public CommonCrypto C headers in the tested SDK do not expose AES-GCM.
Apple CryptoKit has a separate public Swift AES-GCM API; a standalone public
SDK witness verified two NIST vectors and 32 tag mutations, but this is not
a Hue provider. A future explicit SDK adapter or reviewed portable C
dependency would need its own build, packaging, and trusted-boundary review.
No private CommonCrypto SPI or algorithm substitution is used.

Security review:
- NIST standard AES-256-GCM zero-key zero-IV empty and 16-byte public
  vectors independently cross-checked via Python cryptography AESGCM.
  Ten positive exact-output provider cases (0..256 bytes, 0..64 bytes AAD);
  corresponding native Hue pipeline passed C/Cranelift debug/release,
  comparing digest of complete ciphertext/plaintext against independent
  reference. Native C test compares exact bytes and all 16 modified tag
  positions for each case, wrong key, wrong nonce, modified AAD/ciphertext
  where nonempty, bad length refusal, and untouched plaintext sentinel
  on authentication failure. Strict native C11 warnings pass.
- The compiler's general two-reader/one-writer entry domain now accepts
  separately declared checked BorrowHandle protocols (never arbitrary raw
  pointers), and closed pointer-free C records by value. Both complete
  output/read disjoint obligations remain necessary; read/read aliasing
  remains allowed. New verifier regression rejects expired/leaked handle,
  invalid key size, output/input overlap and unchecked raw authority.
- 22 analyzed functions, 20 conditional, 590 conditional + 15 proven
  obligations, 0 unresolved/unchecked/missing contracts; 9 available native
  boundaries include imported hash module. This is conditional native
  provider trust, not a proof of AES, formal side-channel analysis or FIPS
  certification. Native input lengths capped to INT_MAX for consistent
  providers; this is a one-shot authenticated operation.
- References: https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/ns-bcrypt-bcrypt_authenticated_cipher_mode_info
  , https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptdecrypt
  , https://docs.openssl.org/master/man3/EVP_EncryptInit/

## Secure memory cleanup (20:17 PT)
`std::crypto::wipe(&mut bytes)` is explicit allocation-free secret-buffer
cleanup using SecureZeroMemory on Windows and volatile writes elsewhere.
The checked slice proves the byte bounds; the compiler cannot prove removal
of independent copies, registers, pagefiles or OS-internal key data.
Four native Windows debug/release C/Cranelift runs verify exact zeroed
sub-slice, preserved adjacent sentinels and empty-slice behavior. Optimized
Windows x64 assembly retains the SDK secure-zero `rep stosb` instruction,
rather than a removable normal memset. No extra bcrypt dependency is
necessary. Native Apple C development/release passed the same wipe checks;
Linux execution remains unverified.

## Streaming SHA-2 and SHA-512 (Dec 29)

`sha256_begin@()` and `sha512_begin@()` acquire a checked native context.
`hash_update@(context, chunk)` consumes the bytes immediately; the caller
can reuse each input buffer. `hash_finish@(context, &mut digest)` writes a
32- or 64-byte digest matching the algorithm; invalid capacity or failure
leaves the output unchanged. A successful finish is terminal; update and
finish refuse subsequent operations. Always `hash_close(context)` even
after failure. `sha512@` is a fixed-width one-shot convenience.

Windows uses CNG BCryptCreateHash/HashData/FinishHash; Linux uses OpenSSL
EVP_DigestInit_ex/Update/Final_ex; macOS uses CommonCrypto SHA-2 contexts
(native Apple C development/release now passed; Linux source unverified).
Provider bytes never return
as secret-dependent partial results. The independently generated oracle
covers empty messages, split chunks, SHA-2 block and padding boundaries,
wrong-sized output preservation, and repeated finalization. Handle
protocol rejects leaks, double close and use after close during verification.
Streaming HMAC remains a separate follow-up.

References:
- https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptcreatehash
- https://learn.microsoft.com/en-us/windows/desktop/api/bcrypt/nf-bcrypt-bcryptfinishhash
- https://docs.openssl.org/1.1.1/man3/EVP_DigestInit/

Native Windows verification: 28 independent Python hashlib known-answer
cases (14 lengths per algorithm) passed C and Cranelift, debug and release.
Strict C11 Clang warnings are clean. The audited fixture has 40 conditional
functions, 835 conditional obligations, zero unchecked sites and zero
unverified obligations. Three negative fixtures reject handle leaks, double
release and use after release. No external cryptographic certification.

## Streaming HMAC SHA-256/SHA-512

The same scoped hash context can be initialized using `hmac_sha256_begin@`
or `hmac_sha512_begin@`, with a caller-owned key. The provider consumes key
and message chunks synchronously. `hash_finish@` produces the complete
tag; `hmac_finish_verify@` finalizes and verifies without exposing a
computed tag. It returns None for invalid state, size or provider failure,
Some(false) for a full-tag mismatch. No unkeyed SHA context may be used for
MAC verification. Close in all successful acquisition paths.

Windows uses CNG HMAC algorithm handles; Linux uses the OpenSSL 3 EVP_MAC
HMAC interface, with HMAC_CTX for OpenSSL 1.1; macOS uses CommonCrypto
CCHmac. Native Apple C development/release passed the same 24 known-answer
and all 96 altered tag positions; Linux source remains unverified.
No local HMAC primitive. SHA-512 also has one-shot HMAC and full-tag verify.
All scratch tag bytes are wiped; caller buffers and provider-internal
storage are not claimed to be universally erasable.

References:
- https://docs.openssl.org/3.0/man3/EVP_MAC/
- https://docs.openssl.org/1.1.1/man3/HMAC/
- https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/CCHmacInit.3cc.html

Native Windows: 24 independently generated HMAC vectors (12 per algorithm)
pass both native backends in debug/release; all 96 single-byte tag changes
(32+64 positions) reject, invalid tag dimensions and wrong context mode
refuse, completed contexts refuse reuse. Strict C11 warnings clean. The
optimized Windows x64 verification loop traverses the public tag length
with XOR/OR and final SETE, with no per-byte secret-dependent exit; the
scratch wipe remains present. This is an instruction inspection, not a
general hardware timing/security certificate.

## Portable algorithms: verified upstream Monocypher provider

The standard library now embeds the upstream Monocypher 4.0.3 C source,
verified against the publisher's SHA-512 archive checksum. The original
source/header/license bytes are preserved under the vendor directory.
A generated C symbol prefix prevents collisions with an application's own
Monocypher version. PerroC contains 4.0.2; it is not silently imported or
copied because the upstream public-key timing issue was corrected in 4.0.3.
The upstream known issues page documents remaining limitations; we do not
claim all compiler/platform combinations have been side-channel audited.

Allocation-free `blake2b(data,out)` and `blake2b_keyed(key,data,out)`
accept 1..64 byte digest buffers; use 32/64 byte digests for cryptographic
applications. Keyed mode refuses an empty or oversized key instead of
silently lowering to ordinary hashing. Invalid sizes leave output untouched.

Allocation-free `x25519_public(&secret)` and
`x25519_shared(&secret,&peer_public)` use fixed 32-byte input/output
arrays. All-zero agreement is rejected without publishing it. This is
raw Diffie-Hellman, not authenticated key exchange. Generate private
values with the system CSPRNG, authenticate the peer by a real protocol,
derive keys with HKDF and bind both public keys and the transcript.
The caller owns and should erase its keys and copies.

References:
- https://monocypher.org/download/
- https://monocypher.org/bugs
- https://monocypher.org/manual/blake2b
- https://monocypher.org/manual/x25519
- https://www.rfc-editor.org/rfc/rfc7748.html#section-6.1

Native Windows: 14 independent BLAKE2b cases, including keyed mode and
digest/key boundaries; 9 two-way X25519 key-pair scenarios including the
RFC 7748 section 6.1 vector; four low-order input rejections (0, 1, p, p+1).
All produced exact independent results on C and Cranelift dev/release.
The invalid digest length and empty/oversized key probe preserves guard
bytes. Strict Windows Clang C11 compilation passed; no unprefixed
`crypto_*` public symbols are present in the object. Audit: 37 conditional
functions, zero unchecked sites and zero unresolved obligations.

## Portable XChaCha20-Poly1305, no heap allocations

`xchacha20_poly1305_seal(key,nonce,aad,plaintext,out)` and
`xchacha20_poly1305_open(key,nonce,aad,ciphertext,out)` wrap Monocypher
4.0.3 and support the same full trailing 16-byte tag format as AES-GCM.
They use exactly 32-byte keys and 24-byte nonces, refuse malformed lengths,
require every complete read slice to be provably disjoint from the
destination, and accept overlapping read-only slices. The compiler now
models arbitrary numbers of read-only scalar slices paired with one
writer, with a full disjointness contract for every pair; no runtime
alias checks were added. There is no heap-backed key handle or output
scratch allocation. Monocypher authenticates the tag before touching
plaintext; the wrapper rejects oversized messages before entering C.

Use a unique nonce per key, generated with the system CSPRNG or a robust
nonce-management protocol. Do not reuse key/nonce pairs. The tag validity
result is public and the remaining Monocypher return-only timing concern
does not leak any additional information in this wrapper. This is not a
full platform-independent timing certification.

The 11 independent libsodium/PyNaCl vectors cover empty messages/AAD,
stream block edges and 1024-byte inputs. Exact ciphertext, successful
decrypt and invalid dimensions passed C/Cranelift dev/release. Native
byte-exact DLL test also changed every tag byte across all 11 vectors
(176 rejections), key, nonce, AAD, ciphertext and lengths; each rejected
write preserved every output byte and both outer sentinels.

Reproduce the native provider test by building portable.c as a DLL with
the packaged Clang using -O2 -shared and -Wl,--export-all-symbols, then
running examples/crypto_xchacha_oracle/native_tamper.py with its path.

## Password derivation: Argon2id v1.3

`argon2id@(password,salt,params,out)` uses Monocypher's reviewed Argon2id
provider and explicitly allocates its aligned native working memory. Parameters
are typed `Argon2idParams {memory_kib, passes, lanes}`;
`argon2id_default_params()` selects the RFC 9106 memory-constrained recommended
profile (64 MiB, three passes, four lanes). The portable provider computes
lanes serially. Use a fresh cryptographically random salt (at least 16 bytes)
and store it alongside the hash and parameters. This is raw password key
derivation, not PHC string encoding, password-policy enforcement, or a
complete authentication protocol. Choose a workload-appropriate cost and
cap untrusted cost parameters before dispatch, particularly for network services.

This API accepts 16..64 output bytes, 1..16 passes and lanes, and at least
8 KiB per lane up to 256 MiB. Very low accepted costs are for compatibility/
vector testing, not secure password storage defaults. Oversized inputs,
invalid sizes/costs, and native allocation failure return false without
writing the output. The entire work allocation, including the tail rounded
out of the provider's lane geometry, is securely wiped before free. The
256 MiB cap is well below Monocypher's known >32 GiB wipe issue. The caller
remains responsible for password and derived key storage, copies, and wiping.

Nine independent libargon2 (argon2-cffi) vectors include empty password,
16..64-byte outputs, uneven memory with multiple lanes, and the 64 MiB
recommended profile. All match native C and Cranelift dev/release. The
native optimized C fault test rejects allocation failure without modifying
output, observes all 33,792 bytes wiped before free, and rejects oversized
and overflow-like arguments without allocation. Strict C11 warnings pass.
Hue audit: 13 conditional functions, 214 conditional obligations, zero
unresolved or unchecked obligations; aliased output and allocation in an
ordinary nonallocating fn are rejected. No formal side-channel or certification
claim; runtime validated on Windows, other OS sources untested.

Reproduce vectors using argon2-cffi's `examples/crypto_argon2id_oracle/generate.py`;
`native_fault.c` compiles directly with the same provider, no external SDK.
Reference: https://www.rfc-editor.org/rfc/rfc9106.html#section-4 and
https://monocypher.org/manual/argon2 .

## Ed25519 signatures with strict public point validation

`ed25519_public(&seed)`, `ed25519_sign(&seed,message)`, and
`ed25519_verify(&public,message,&signature)` use the upstream optional
Monocypher 4.0.3 Ed25519 SHA-512 implementation (RFC 8032), **not** its
BLAKE2b EdDSA variant. The seed and public key are fixed 32-byte arrays;
signatures are exactly 64 bytes. A signing call derives its own public half
from the seed rather than accepting an externally supplied key pair, then
wipes the temporary seed and secret-key copies. All three calls are
allocation-free. Caller-owned seed/keys remain the caller's responsibility.
Use secure random seeds, and use a protocol to associate the public key with
an authentic identity; this interface doesn't replace certificate validation.

The optional, byte-exact provider files were extracted from the same previously
SHA512-verified release archive as the base source. No upstream primitive was
rewritten. Upstream's cofactored equation intentionally allows noncanonical
point encodings and low-order components. For this API the private C
boundary additionally decodes and re-encodes both public key A and signature
point R, rejects noncanonical y encodings/identity, and checks `[L]P=0` using
the provider's existing point doubling and addition with the public RFC 8032
subgroup-order constant. This strictly requires prime-order public points;
the upstream verifier rejects `S >= L`. These additional public-input checks
are not performed on secret scalars and use no new field arithmetic. The
policy is deliberately stricter than a permissive cofactored verifier; do not
substitute it into a protocol that mandates different point acceptance rules.

Independent native tests use libsodium/PyNaCl, including two RFC 8032 vectors,
8 generated deterministic seeds/messages and all 640 signature-byte tamper
positions. They compare arbitrary 1024 compressed point encodings against
libsodium's point classifier (57 valid, zero acceptance disagreements), also
rejecting explicit identity, order-two, order-four, mixed-order key and R,
noncanonical encoding, scalar L, malformed lengths and changed messages.
Native C11 strict warnings pass and no unprefixed crypto symbols are exported.
Hue audit: 18 conditional functions, 264 obligations, zero unchecked or
unresolved obligations. No claim of a formal cryptographic audit, side-channel
certification, or resistance to hardware faults.

References: https://monocypher.org/manual/ed25519 and
https://www.rfc-editor.org/rfc/rfc8032.html .


## Native Apple Silicon verification (Dec 30)

On M1, the existing independent SHA-256/HMAC/RNG, HKDF, streaming SHA-2,
streaming MAC, wipe, portable BLAKE2b/X25519, XChaCha20-Poly1305, Argon2id
and Ed25519 oracle examples all executed successfully with the native Hue
C backend in development and release. Each private project source is
removed before executing the relocated binary. The system Security framework
is linked only by the reached randomness provider; the other tested examples
link libSystem, not an external OpenSSL/crypto dylib. Cranelift on Apple
arm64 is not yet a native backend.

Reproduce using the checkout compiler:

```sh
cargo test --locked --test std_crypto -- --test-threads=1
cargo test --locked --test std_crypto macos_ -- --include-ignored --test-threads=1
```

The native C fixture additionally calls actual SecRandom across the 1 MiB
chunk boundary, verifies SHA-512 terminal/invalid-capacity guards, compares
an existing independent XChaCha public vector with all 33 ciphertext/tag
bytes altered separately and checks unchanged output for key, nonce, AAD
and size errors, and checks the RFC 8032 empty-message vector with all 64
signature-byte mutations. AES-GCM refusal leaves the output untouched.
Existing strict C fixtures exercise first/middle/last RNG failure clearing,
8,159/8,160-byte HKDF exact digests and 8,161-byte refusal, plus Argon2id
allocation failure and all 33,792 work bytes wiped before free. All are
functional boundary tests, not a proof of system entropy or cryptographic
certification. Apple Clang C11 strict warnings passed for the actual
provider units. Linux native execution remains a separate verification gap.

An optional Python-stdlib-only native check reuses the committed independent
PyNaCl ciphertext arrays and RFC/libsodium signature vectors (it is not a
fresh libsodium point-classifier comparison). On this Mac it verified all 11
XChaCha vectors with 176 altered tag bytes and 1,521 altered ciphertext bytes,
and all 10 Ed25519 signatures with 640 altered signature bytes. All refused
output-writing operations preserved their sentinels. Reproduce without
installing a Python crypto package:

```sh
d=$(mktemp -d)
xcrun -sdk macosx clang -std=c11 -O2 -Wall -Wextra -Werror -dynamiclib \
  std/src/crypto/portable.c std/src/crypto/ed25519_provider.c -o "$d/portable.dylib"
python3 tests/fixtures/crypto/macos_vector_tamper.py "$d/portable.dylib"
```
