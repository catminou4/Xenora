# Guest asymmetric cryptography, key storage and PKCS#12

Xenora provides a CPU-only research profile of public desktop Windows
Cryptography Next Generation (CNG) interfaces for original PE32+ programs.
Issue #2976 adds asymmetric primitives, key storage, certificate private-key
association and Cryptographic Message Syntax (CMS) creation alongside the
existing BCrypt symmetric encryption, hashing and certificate verification
paths. The implementation runs in a native ARM64 process.

The new dependency-free, safe-Rust `xenora-cng` crate implements the underlying
algorithms from public specifications. Its arithmetic is variable-time.
Private values may exist in temporary buffers or arithmetic intermediates.
This is a local test facility for synthetic keys and messages. It has no
production side-channel, secret-erasure or security assurance.

## Algorithms and key formats

| Algorithm | Admitted operations |
| --- | --- |
| RSA, 2048 or 3072 bits | Generate and validate keys, PKCS#1 v1.5 and PSS signatures over supplied digests, PKCS#1 v1.5 and OAEP encryption/decryption. PSS and OAEP support the admitted hash algorithms and explicit parameters. |
| ECDSA, NIST P-256 and P-384 | Generate, import and validate points and private scalars. Sign supplied digests with deterministic RFC 6979 nonces and verify signatures. CNG signatures are fixed-width big-endian `r || s`. |
| ECDH, NIST P-256 and P-384 | Generate and import compatible keys, validate matching curves and derive the fixed-width shared secret. |
| X25519 | RFC 7748 scalar multiplication, public-key validation at the agreement boundary and all-zero shared-secret refusal. |
| Hashes and derivation | SHA-1, SHA-256, SHA-384 and SHA-512, HMAC, PBKDF2, HKDF, SP 800-108 counter-mode HMAC KDF, SP 800-56A concatenation KDF and the RFC 7292 password-based derivation. |

The RSA public, private-prime and full-private blob layouts follow the
documented `BCRYPT_RSAKEY_BLOB` fields (RSA1, RSA2 and RSA3). The fixed-curve
ECC public and private blob layouts distinguish ECDSA and ECDH P-256 and
P-384. `PUBLICBLOB` and `PRIVATEBLOB` aliases select compatible formats.
Lengths, curve identifiers, point coordinates, RSA parameters and
private/public consistency are validated before accepting a key. The
ASN.1 SubjectPublicKeyInfo (SPKI) and PKCS#8 codecs also support RSA,
P-256, P-384 and X25519. The X25519 selector is a Xenora profile name and
SPKI/PKCS#8 and agreement have public RFC encodings. Windows generic ECC
blob layouts for X25519 and other curve identifiers have no implementation
or interoperability evidence.

Sources include [RFC 8017](https://www.rfc-editor.org/rfc/rfc8017),
[FIPS 186-5](https://csrc.nist.gov/pubs/fips/186-5/final),
[SP 800-186](https://csrc.nist.gov/pubs/sp/800/186/final),
[RFC 6979](https://www.rfc-editor.org/rfc/rfc6979),
[RFC 7748](https://www.rfc-editor.org/rfc/rfc7748),
[RFC 8410](https://www.rfc-editor.org/rfc/rfc8410),
[RFC 5280](https://www.rfc-editor.org/rfc/rfc5280),
[RFC 5208](https://www.rfc-editor.org/rfc/rfc5208),
[Microsoft RSA key blobs](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/ns-bcrypt-bcrypt_rsakey_blob)
and [Microsoft ECC key blobs](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/ns-bcrypt-bcrypt_ecckey_blob).

## BCrypt object lifetime and derivation

The guest opens the supported named RSA, ECDSA and ECDH providers through
`BCryptOpenAlgorithmProvider`, creates an unfinalized key pair with
`BCryptGenerateKeyPair`, and commits its generated material with
`BCryptFinalizeKeyPair`. A compatible imported key pair is immediately
usable. Provider, key and agreed-secret handles are distinct and operate
within the guest's service state. A failed import does not publish a key.
Destroying a key or agreed-secret handle invalidates that handle.

`BCryptSignHash` and `BCryptVerifySignature` enforce key roles and supported
padding information. `BCryptEncrypt` and `BCryptDecrypt` dispatch the RSA
profile with explicit padding flags and without an IV. The existing
symmetric paths retain their separate contracts. `BCryptExportKey` reports
the required blob size on a null output and refuses insufficient buffers.
Pointer-bearing padding and derivation structures follow the Win64 layout.

`BCryptSecretAgreement` requires a private agreement key and a matching
peer public key. `BCryptDeriveKey` accepts the bounded `HASH`, `HMAC`,
`HKDF` and `SP800_56A_CONCAT` forms. The
`SP800_108_CTR_HMAC` form on an agreement secret is a Xenora convenience
using the documented label and context buffer fields. HKDF uses the hash
property and one salt-and-finalize or PRK-and-finalize transition before
expansion. Concatenation derivation consumes the supplied AlgorithmID,
PartyUInfo and PartyVInfo, with optional SuppPubInfo and SuppPrivInfo.
The runtime accepts bounded inputs up to 1 MiB for the asymmetric CNG
helpers and outputs up to 65,536 bytes for derivation. Duplicate singleton
parameters, inconsistent requested lengths, unsupported parameters and
invalid key roles fail explicitly.

Citations include [BCryptGenerateKeyPair](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptgeneratekeypair),
[BCryptDeriveKey](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptderivekey),
[NCryptDeriveKey](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptderivekey),
[RFC 5869](https://www.rfc-editor.org/rfc/rfc5869),
[SP 800-108 Rev. 1](https://csrc.nist.gov/pubs/sp/800/108/r1/upd1/final) and
[SP 800-56A Rev. 3](https://csrc.nist.gov/pubs/sp/800/56/a/r3/final).

## NCrypt synthetic software key storage provider

`ncrypt.dll` models the public Microsoft Software Key Storage Provider.
`NcryptProfile` is an explicit host-owned in-memory profile that may be
shared across two guest startups through
`ServicesState::with_ncrypt_profile`. Distinct profiles remain isolated.
Named records persist while a profile is retained, including after the
original guest closes its key handle. A fresh startup opens an independent
handle to the stored record. The profile is lost with its owning host
process. It does not write a Windows registry, credential store, key file
or host keychain.

The admitted calls cover provider enumeration/open, algorithm enumeration
and support, named and ephemeral key creation, finalization, open,
enumeration, property queries, property setting in the supported
pre-finalization state, import/export, signing and verification,
encryption/decryption, secret agreement and derivation, deletion,
and object/buffer release. A name is bounded to 128 UTF-16 code units,
and path separators are refused. A profile admits at most 64 named records;
the guest state admits 128 live objects and 256 provider-owned enumeration
buffers. Enumerated names and structures belong to the provider and must
be released with `NCryptFreeBuffer`. Handles are released with
`NCryptFreeObject`. Deletion removes the corresponding named record.
Overwrite requires its explicit flag and an old handle cannot delete a
replacement record.

Supported metadata includes provider name, implementation type, version
and maximum name length, and key algorithm, group, length, name, unique
name, usage and export policy. Usage bits restrict private signing,
decryption and agreement. Plain private blobs and plaintext PKCS#8
require the plaintext export permission. Password-encrypted PKCS#8
uses the encrypted-export permission. `OpaqueTransport` is Xenora's
synthetic authenticated profile-local envelope, using AES-256-GCM and
carrying the algorithm, name provenance, usage and export policy.
Import accepts a compatible authenticated envelope from the same explicit
profile, preserving policy. An explicit destination for a named source
must match its source name. The format has no Windows opaque blob
compatibility evidence. Its profile wrapping key is in memory.

Legacy asymmetric CryptoAPI provider contexts are unsupported by
`NCryptTranslateHandle`, which returns `NTE_NOT_SUPPORTED`. Hardware
providers, platform TPM keys, smart cards, enterprise key isolation, machine
key storage, user prompts and arbitrary provider names are outside this
profile.

See [NCryptCreatePersistedKey](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptcreatepersistedkey),
[NCryptImportKey](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptimportkey),
[NCryptExportKey](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptexportkey),
[NCryptGetProperty](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptgetproperty)
and [key storage property identifiers](https://learn.microsoft.com/en-us/windows/win32/seccng/key-storage-property-identifiers).

## Password-authenticated PKCS#12 and certificate association

The `crypt32.dll` PFX functions recognize a definite-length DER version 3
PKCS#12 envelope with password integrity. Import authenticates the MAC
before decrypting any encrypted safe contents. The admitted profile
includes HMAC-SHA1 and HMAC-SHA256 MACs, unencrypted data and encrypted data
content, PKCS#8 private-key bags, shrouded private-key bags and X.509
certificate bags. PBES2 supports PBKDF2 with HMAC-SHA1 or HMAC-SHA256 and
AES-128/192/256-CBC with padding. Legacy RFC 7292 SHA1 and three-key 3DES
PBE is accepted for decryption. Export emits password-authenticated
HMAC-SHA256 PFX with PBES2/PBKDF2-HMAC-SHA256/AES-256-CBC private-key bags
and certificate data. Export obtains fresh entropy from the host random
source. The original fixture generator uses deterministic entropy only
for test bytes.

The password-based derivation uses the UTF-8 password bytes for PBES2 and
the UTF-16 big-endian password with terminator for the PKCS#12 derivation.
The guest passes null-terminated UTF-16 passwords. A null password is
treated as an empty password. The admitted bag attributes are BMPString
`friendlyName` (Basic Multilingual Plane scalars) and octet-string
`localKeyId`. Limits are 4 MiB per PFX, 64 safe-content objects and 64
bags, 100,000 iterations per password-based operation, 64-byte salts and
1,024 UTF-8 password bytes. Unsupported bag types, attributes, algorithms,
indefinite-length encodings, absent MACs and malformed input are refused.

The PFX import certificate profile is RSA or P-256 as supported by the
existing X.509 parsing boundary. A private key must match exactly one
certificate's public key and any mutually present local key IDs. Import
retains certificate attributes. `PKCS12_NO_PERSIST_KEY` creates
store-local associations; the default named import admits one private
key per archive so a failed multi-key import cannot leave a partial
persistent record. The named key's deterministic name is `pfx-` followed
by the lowercase hexadecimal first 20 bytes of the certificate DER
SHA-256 digest. The exportable flag and the certificate KeyUsage extension
limit the associated key's permissions. A certificate-only export is
supported, while export of private bags is subject to flags and the
current NCrypt export policy.

`CryptAcquireCertificatePrivateKey` requires a CNG selection flag. It
returns a new caller-owned NCrypt handle, `CERT_NCRYPT_KEY_SPEC` and the
caller-free indicator. The caller frees this handle through
`NCryptFreeObject`. A named acquisition checks the current key against
the certificate association. `CryptFindCertificateKeyProvInfo` resolves
a valid named association. The TLS credential lookup and CMS signing
recheck live private material and usage before obtaining credentials.
Already acquired SSPI credentials follow the existing credential
lifetime. The certificate association itself follows the certificate
context and store lifetime. Explicitly imported PFX certificates are
local store contents and become trust anchors only through the separate
explicit trust-store operation.

`CryptImportPublicKeyInfoEx2` and
`CryptExportPublicKeyInfoFromBCryptKeyHandle` convert supported
Win64 `CERT_PUBLIC_KEY_INFO` structures to and from BCrypt public keys
using RSA, P-256, P-384 or X25519 SPKI fields where admitted by the
key codec. Export uses a checked size-query/output contract with the
algorithm OID, DER parameters and public-key bits in the caller's buffer.

See [RFC 7292](https://www.rfc-editor.org/rfc/rfc7292),
[RFC 8018](https://www.rfc-editor.org/rfc/rfc8018),
[PFXImportCertStore](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-pfximportcertstore),
[PFXExportCertStoreEx](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-pfxexportcertstoreex),
[CryptAcquireCertificatePrivateKey](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptacquirecertificateprivatekey)
and [CryptImportPublicKeyInfoEx2](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptimportpublickeyinfoex2).

## CMS message creation and decryption

`CryptSignMessage` emits bounded DER SignedData with SHA-256 and a
single RSA PKCS#1 v1.5 or P-256 ECDSA signer, identified by issuer and
serial number. It supports attached or detached data and an explicit
zero- or one-certificate inclusion request. Other signer sets,
authenticated and unauthenticated attributes, CRLs and alternate
signature algorithms are unsupported. The existing
`CryptVerifyMessageSignature` and
`CryptVerifyDetachedMessageSignature` remain trust-gated and implement
their existing embedded-certificate requirements.

`CryptEncryptMessage` and `CryptDecryptMessage` admit one RSA recipient
identified by issuer and serial number, RSA PKCS#1 v1.5 key transport
and AES-256-CBC encrypted content. The decrypting certificate's associated
key and allowed usage must match the supplied store. Unsupported
recipients, algorithms, content structures and invalid padding fail
explicitly. This CMS EnvelopedData profile provides encryption with
no content authentication. A caller requiring integrity must use
separate authenticated protection. The message operations use bounded
data up to 4 MiB.

See [RFC 5652](https://www.rfc-editor.org/rfc/rfc5652),
[CryptSignMessage](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptsignmessage),
[CryptEncryptMessage](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptencryptmessage)
and [CryptDecryptMessage](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptdecryptmessage).

## Evidence and reproduction

Original fixtures use only public synthetic keys and certificates.
The native ARM64 OpenSSL 3.5.9 tool generated independent modern and
legacy PFX records in `crates/cng/tests/fixtures` and the separate CMS
EnvelopedData fixture. The 19 CNG tests passed locally, covering RFC
6979 ECDSA, RFC 7748 X25519, RFC 5869 HKDF, published AES/DES/hash
answers, independent RSA-2048/3072 padding vectors, exact CNG and DER
key bytes, PFX MAC and ciphertext bytes, OpenSSL archive imports and
bounded malformed DER and PFX inputs. The Python oracle reproduces
13 checked-in byte sequences independently of the Rust implementation.
RSA decryption scans the entire decoded padding structure before
releasing plaintext and returns a uniform padding failure. The
arithmetic and scans remain variable-time.

The original freestanding PE32+ witness was compiled with native
ARM64 Clang and LLD. It passed on the ARM64 DBT at quanta 1 and 64 and
on the x86-64 interpreter. Each run starts two independent guest service
instances sharing only the explicit NCrypt profile and a public
signature witness. It covers BCrypt RSA-PSS, OAEP, ECDSA, ECDH and
X25519, HKDF and counter-mode derivation, public blobs, NCrypt
policy, transport, enumeration, derivation, reopen and deletion, PFX
authentication, named and ephemeral associations, public key conversion,
CMS SignedData verification and single-recipient EnvelopedData.
The negative cases include altered signatures and ciphertext, incorrect
passwords, pending and closed keys, foreign handles, stale certificate
associations and refused private exports.

Reproduction from the repository root:

```sh
python3 crates/cng/tests/oracle.py --check
fixtures/pe/cng-ncrypt-pfx/build.sh --check
cargo test --locked -p xenora-cng
cargo test --locked -p xenora-loader --lib services::ncrypt::tests
cargo test --locked -p xenora-loader --lib services::crypt32::pfx::tests
cargo test --locked -p xenora-loader --test guest_cng_ncrypt_pfx
```

The requested loader regression suite passed 205 tests, including the three
witness modes. The explicitly excluded damaged-table test and the existing
ignored 16,777,216-iteration PBKDF2 test were not run. The three NCrypt
and two Crypt32 unit tests also passed, including independent OpenSSL
CMS decryption. Formatting, Clippy with warnings denied, service generation,
status, inventory, claims and dependency-direction checks succeeded.

The evidence is local Class A synthetic CPU/runtime execution on native
ARM64 macOS. Two independent static reviews re-derived algorithm and
ABI expectations from public specifications and identified corrections.
Independent runtime rerun and maintainer acceptance remain pending.
Windows and Xbox compatibility, protected content and game execution
remain unverified.
