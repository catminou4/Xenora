# Local TLS, certificates and Schannel SSPI

The synthetic Win64 guest runtime provides a bounded certificate and secure-channel surface through `crypt32.dll`, `wintrust.dll` and `secur32.dll`. These services operate within a guest session against explicitly configured trust anchors, using the session clock for certificate validity. There is no host Keychain integration, system trust import, external certificate retrieval, or network revocation service.

The implementation is intended for original public-ABI fixtures and local protocol research. In particular, the asymmetric arithmetic in `xenora-tls` is variable-time. The crate is not a production TLS or certificate-validation library. No Windows or Xbox execution or commercial game compatibility is established by these synthetic fixtures.

## Certificate and signed-message engine

The `xenora-tls` crate is pure Rust with unsafe code forbidden. Its public implementation is divided into:

| Module | Supported profile |
| --- | --- |
| `der` | Bounded, definite-length ASN.1 Distinguished Encoding Rules with canonical length, tag and primitive checks and limited nesting. |
| `pk` | RSA PKCS#1 v1.5 and PSS verification for 1024- to 4096-bit keys, SHA-256/384/512, and NIST P-256 (secp256r1) public-key validation, ECDSA signing and verification, and ECDHE shared secrets. NIST P-384 ECDSA with SHA-384, and Ed25519 (RFC 8032), through `xenora-cng`. |
| `x509` | X.509 certificate decoding, explicit trust anchors, time validity, signature and path checks, `BasicConstraints`, `KeyUsage`, extended key usages (EKU), and DNS/IP subject alternative names (SAN). |
| `pkcs7` | SHA-256 SignedData with one signer and embedded or detached data, signed-attribute verification, code-signing chain validation, and a bounded PE32+ Authenticode profile. |
| `tls12` | Client and server TLS 1.2 handshake and authenticated record exchange using ECDHE and AES-128-GCM, with application protocol negotiation (ALPN). |
| `tls13` | Client and server TLS 1.3 (RFC 8446) as an in-memory state machine. See below. |
| `negotiate` | Selects TLS 1.2 or TLS 1.3 from the first flight and writes and checks the RFC 8446 section 4.1.3 downgrade sentinel. |

Certificates are admitted from DER rather than the host certificate APIs. The validator supports exact DER distinguished-name matching, explicit leaf-to-anchor chains, the session time, issuer CA and path-length constraints, signature checks, and the applicable key-usage and EKU constraints. Chain construction is bounded to 16 certificates and a finite search budget. DNS endpoint matching uses SAN, case-insensitive ASCII comparison, and a whole leftmost label wildcard such as `*.example.local`. IP endpoints must match the binary IP SAN. A wildcard cannot span several labels or match the bare suffix. Other GeneralName forms, unknown critical extensions and unsupported name or policy restriction extensions are refused. Name normalization beyond this profile, certificate policy processing, automatic issuer retrieval, CRLs and OCSP are unsupported. RSA-PSS certificate signatures use matching SHA-256/384/512 message and MGF1 hashes and digest-sized salt.

The certificate, encoding and cryptographic profiles are based on the public specifications [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280), [RFC 5652](https://www.rfc-editor.org/rfc/rfc5652), [RFC 8017](https://www.rfc-editor.org/rfc/rfc8017), [RFC 6979](https://www.rfc-editor.org/rfc/rfc6979), and the [NIST Digital Signature Standard](https://csrc.nist.gov/pubs/fips/186-5/final).

## Crypt32

The session certificate store supports explicitly populated local `ROOT` and `Disallowed` stores through the system-store provider names. The existing memory stores remain available for leaf and intermediate certificates. Adding a certificate to a memory store alone does not implicitly trust it.

- `CertGetCertificateChain` constructs a bounded chain and publishes the Win64 `CERT_CHAIN_CONTEXT`, simple chain, element pointer array and certificate contexts. Call `CertFreeCertificateChain` to release the chain.
- `CertVerifyCertificateChainPolicy` implements the admitted BASE, SSL and AUTHENTICODE policy subset. Policy validation returns its trust result through `CERT_CHAIN_POLICY_STATUS.dwError`. Certificate trust failure can therefore accompany a successful ABI call.
- `CertGetNameStringA/W` includes common-name and DNS-name lookup. `CertFindCertificateInStore` includes subject common-name substring and exact DER issuer-name lookup. The existing enumeration and reference-counted context operations remain part of the memory-store surface.
- `CryptVerifyMessageSignature` and `CryptVerifyDetachedMessageSignature` verify the admitted PKCS#7/CMS profile. Xenora also checks the signer against the explicit session trust anchors and the code-signing purpose. A returned signer context is released with `CertFreeCertificateContext`.

Supported certificates expose the original DER and a decoded guest `CERT_INFO` graph containing serial number, signature and public-key algorithms, issuer and subject names, validity, key bits and extensions. All nested allocations live with the owning certificate context. Legacy shape-only memory-store fixtures retain a null `pCertInfo`. Unsupported context flags, external callbacks, broader chain policies and revocation requests are outside this surface.

Public ABI references: [CertGetCertificateChain](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-certgetcertificatechain), [CertVerifyCertificateChainPolicy](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-certverifycertificatechainpolicy), [CryptVerifyMessageSignature](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-cryptverifymessagesignature).

## WinTrust and Authenticode

`WinVerifyTrust` accepts the generic verification version 2 action in the noninteractive, offline profile. It accepts a file path in the synthetic `C:` or mounted `P:` guest virtual filesystem, or a memory blob containing a supported PE32+ image or PKCS#7 message. A blob can also supply detached message content and its signature. File-handle and external subject-provider processing are unsupported.

Authenticode verification calculates SHA-256 over PE32+ headers, ordered raw sections and overlay bytes, excluding the checksum, certificate-table directory entry and terminal certificate table. The admitted PE profile has contiguous raw sections and a terminal aligned `WIN_CERTIFICATE` PKCS#7 entry. It verifies the signed indirect-data digest and the signer chain. Multiple certificate entries, ambiguous section gaps, optional SpcPeImageData flags/link payloads, countersignature and timestamp trust are outside the supported profile.

The service distinguishes unsigned images, a modified image digest or invalid signature, expired certificates, untrusted roots and explicit distrust. State handles from `WTD_STATEACTION_VERIFY` are bounded local objects and are released using `WTD_STATEACTION_CLOSE`.

Public ABI references: [WinVerifyTrust](https://learn.microsoft.com/en-us/windows/win32/api/wintrust/nf-wintrust-winverifytrust), [WINTRUST_DATA](https://learn.microsoft.com/en-us/windows/win32/api/wintrust/ns-wintrust-wintrust_data), [PE format](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format).

## TLS 1.3 engine

`xenora-tls` implements one-round-trip (1-RTT) TLS 1.3 handshakes with ephemeral Diffie-Hellman over X25519 or P-256, the `TLS_AES_128_GCM_SHA256`, `TLS_AES_256_GCM_SHA384` and `TLS_CHACHA20_POLY1305_SHA256` suites, HelloRetryRequest, ALPN, server and client certificates (RSA-PSS, ECDSA P-256 and P-384, Ed25519), session tickets with a fresh key exchange on resumption, KeyUpdate in both directions, bounded record padding and `close_notify`. The caller supplies random values and ephemeral scalars and moves the bytes between peers.

0-RTT early data, external pre-shared keys, key exchange without Diffie-Hellman, post-handshake authentication and the record size limit extension are not implemented. As for the rest of the crate, the arithmetic is variable-time and must not protect real secrets.

`xenora-cng` provides ChaCha20-Poly1305 (RFC 8439), XChaCha20-Poly1305 (the construction of draft-irtf-cfrg-xchacha-03) and Ed25519 with refusal of non-canonical scalars and points and of low-order points. These two AEAD ciphers are library functions; no `bcrypt.dll` algorithm provider exposes them.

## Schannel secure-channel subset

The admitted Schannel Security Support Provider Interface (SSPI) is available under `secur32.dll` and the registered `schannel.dll` and `sspicli.dll` aliases. It accepts documented Win64 credential and buffer layouts for the bounded TLS 1.2 and TLS 1.3 profile.

`AcquireCredentialsHandleA/W` takes `SCHANNEL_CRED` or `SCH_CREDENTIALS`. The protocol bits for TLS 1.2 and TLS 1.3 select the offered versions. Of the `TLS_PARAMETERS` restrictions, disabled protocols and a disabled `AES` or `CHACHA20_POLY1305` cipher are honoured; a restriction the adapter cannot honour refuses the credential.

A server credential, and a client credential used for mutual authentication, requires a synthetic certificate chain and matching private key. The fixture-only service `xenora_fixture.dll!XenoraAttachTlsPrivateKey` attaches a test key to a previously created certificate context and checks it against the certificate public key: kind 1 is a P-256 scalar, 2 a bounded PKCS#1 RSA private key, 3 a P-384 scalar and 4 an Ed25519 seed. This is an original Xenora fixture interface, and Ed25519 Schannel credentials are a Xenora extension.

| Suite | Identifier |
| --- | --- |
| TLS_AES_128_GCM_SHA256 | 0x1301 |
| TLS_AES_256_GCM_SHA384 | 0x1302 |
| TLS_CHACHA20_POLY1305_SHA256 | 0x1303 |
| TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 | 0xC02B |
| TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 | 0xC02F |

An application drives the client or server through `InitializeSecurityContextA/W` and `AcceptSecurityContext` and passes handshake tokens between peers until completion. `SECBUFFER_APPLICATION_PROTOCOLS` offers or selects ALPN names. `ASC_REQ_MUTUAL_AUTH` requires a client certificate. The client verifies the server chain and hostname against the session trust anchors, and both sides check every member of a peer path against the session `Disallowed` store.

`QueryContextAttributesA/W` supports stream sizes, the peer certificate, connection information, application protocol, negotiation information and session information. ChaCha20-Poly1305 has no Windows algorithm identifier, so its cipher field is zero.

`EncryptMessage` and `DecryptMessage` use stream header, data and trailer buffers, including missing and extra buffer reporting. A TLS 1.3 post-handshake record (a session ticket or KeyUpdate) makes `DecryptMessage` return `SEC_I_RENEGOTIATE`; the application then calls the handshake function again, as Microsoft documents. Microsoft documents no way to request a KeyUpdate, so mapping `ApplyControlToken(SCHANNEL_RENEGOTIATE)` to one is a Xenora choice. `ApplyControlToken` also supports shutdown.

Client session tickets are cached in the guest session by credential handle and server name, at most 32 of them. The secure-channel engine opens no sockets. TLS 1.0 and 1.1, renegotiation, 0-RTT, manual certificate validation, external credential providers and certificate revocation are outside the profile.

Public protocol and ABI references: [RFC 8446](https://www.rfc-editor.org/rfc/rfc8446), [RFC 7301](https://www.rfc-editor.org/rfc/rfc7301), [RFC 8439](https://www.rfc-editor.org/rfc/rfc8439), [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032), [RFC 5246](https://www.rfc-editor.org/rfc/rfc5246), [RFC 5289](https://www.rfc-editor.org/rfc/rfc5289), [InitializeSecurityContext (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/initializesecuritycontext--schannel), [AcceptSecurityContext (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/acceptsecuritycontext--schannel), [EncryptMessage (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/encryptmessage--schannel), [DecryptMessage (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/decryptmessage--schannel).

## Reproduction and evidence

`fixtures/pki/generate.py` creates deterministic, original test-only certificate and signing material from public algorithms. The fixtures include an RSA root, ECDSA intermediate, RSA and ECDSA TLS server identities, a code-signing certificate, expired and invalid certificate-chain cases, wildcard and IP SANs, and embedded and detached signed messages. Never use these fixture private keys for other purposes.

The freestanding `fixtures/pe/tls-x509-sspi` witness is compiled for guest x86-64 with native ARM64 Clang and LLD. It supplies explicit trust anchors, inspects the guest ABI structures, handles signed, modified and unsigned PE images, and drives both Schannel roles through a memory connection. Its startup test requests the ARM64 dynamic binary translator (DBT) with scheduler quanta 1 and 64 and the x86-64 interpreter with quantum 64. The source contains check codes for the individual guest assertions.

Run the focused checks from the repository root.

```sh
python3 fixtures/pki/generate.py --check
fixtures/pe/tls-x509-sspi/build.sh --check
cargo test --locked -p xenora-tls
cargo test --locked -p xenora-loader --test guest_tls_x509_sspi --test guest_crypt32 --test runtime_services
```

The earlier TLS 1.2 work recorded 19 passing core TLS tests with no ignored tests. It covers DER admission, RSA and P-256 known-answer vectors, certificate paths and hostname matching, signed-data verification, Authenticode digest ranges, TLS PRF and AES-GCM vectors, RSA/ECDSA handshake and record loopbacks, and fixed-budget parser robustness checks. The original PE32+ witness passed its four configured startup runs, including both DBT quanta, the interpreter, and a separate expired Authenticode clock. All four generated PE files reproduced byte-for-byte. These are local synthetic class A results. Independent campaign acceptance and interoperability against an independent TLS stack remain unverified. This CPU-only surface has no GPU evidence.

### TLS 1.3 additions

`fixtures/pki/modern.py` is a separate Python implementation of the public Ed25519, deterministic ECDSA P-384, ChaCha20-Poly1305 and TLS 1.3 key-schedule specifications; it writes the P-384 and Ed25519 test identities and vectors. `crates/tls/tests/rfc8448` holds traces extracted from RFC 8448, and `crates/cng/tests/wycheproof` holds converted Apache-2.0 vectors from Project Wycheproof.

The `fixtures/pe/tls13-schannel` witness drives both Schannel roles through a memory connection with Ed25519 certificates on both sides, X25519, ChaCha20-Poly1305, ALPN, tickets, KeyUpdate and a refused TLS 1.2 downgrade, on the x86-64 interpreter and the ARM64 translator at quanta 1 and 64.

```sh
python3 fixtures/pki/modern.py --check
fixtures/pe/tls13-schannel/build.sh --check
cargo test --locked -p xenora-cng -p xenora-tls
cargo test --locked -p xenora-loader --test guest_tls13_schannel
```

Both peers of the guest witness use the same engine. The RFC 8448 replay checks the engine against published traces, but no connection to another TLS implementation has been run. These are local synthetic class A results; see `CLAIM-LOCAL-TLS13`.
