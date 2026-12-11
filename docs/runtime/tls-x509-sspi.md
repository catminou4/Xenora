# Local TLS, certificates and Schannel SSPI

The synthetic Win64 guest runtime provides a bounded certificate and secure-channel surface through `crypt32.dll`, `wintrust.dll` and `secur32.dll`. These services operate within a guest session against explicitly configured trust anchors, using the session clock for certificate validity. There is no host Keychain integration, system trust import, external certificate retrieval, or network revocation service.

The implementation is intended for original public-ABI fixtures and local protocol research. In particular, the asymmetric arithmetic in `xenora-tls` is variable-time. The crate is not a production TLS or certificate-validation library. No Windows or Xbox execution or commercial game compatibility is established by these synthetic fixtures.

## Certificate and signed-message engine

The `xenora-tls` crate is pure Rust with unsafe code forbidden. Its public implementation is divided into:

| Module | Supported profile |
| --- | --- |
| `der` | Bounded, definite-length ASN.1 Distinguished Encoding Rules with canonical length, tag and primitive checks and limited nesting. |
| `pk` | RSA PKCS#1 v1.5 and PSS verification for 1024- to 4096-bit keys, SHA-256/384/512, and NIST P-256 (secp256r1) public-key validation, ECDSA signing and verification, and ECDHE shared secrets. |
| `x509` | X.509 certificate decoding, explicit trust anchors, time validity, signature and path checks, `BasicConstraints`, `KeyUsage`, extended key usages (EKU), and DNS/IP subject alternative names (SAN). |
| `pkcs7` | SHA-256 SignedData with one signer and embedded or detached data, signed-attribute verification, code-signing chain validation, and a bounded PE32+ Authenticode profile. |
| `tls12` | Client and server TLS 1.2 handshake and authenticated record exchange using ECDHE and AES-128-GCM. |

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

## Schannel secure-channel subset

The admitted Schannel Security Support Provider Interface (SSPI) is available under `secur32.dll` and the registered `schannel.dll` and `sspicli.dll` aliases. It accepts documented Win64 credential and buffer layouts for the bounded TLS 1.2 profile.

A server credential requires a synthetic certificate chain and matching private key. The fixture-only service `xenora_fixture.dll!XenoraAttachTlsPrivateKey` attaches a test P-256 scalar or bounded PKCS#1 RSA private key to a previously created certificate context and checks its association with the certificate public key. This is an original Xenora fixture interface.

The two admitted cipher suites are:

| TLS 1.2 suite | Identifier |
| --- | --- |
| TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 | 0xC02B |
| TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 | 0xC02F |

The client uses the verified server certificate chain and requested hostname, validates the ECDHE exchange signature and derives traffic keys. The guest SSPI adapter also checks all members of that path against the session Disallowed store before releasing handshake output. Both sides authenticate the handshake with Finished messages. The record path frames application data, uses monotonically progressing directional sequences, authenticates data with AES-GCM, and verifies close_notify.

An application acquires a credential with `AcquireCredentialsHandleA/W`, drives the client or server through `InitializeSecurityContextA/W` and `AcceptSecurityContext`, and passes handshake tokens between peers until completion. Caller-managed and SSPI-allocated token buffers are supported in the admitted stream profile. `QueryContextAttributesA/W` supports stream sizes, the available peer certificate and connection information. The stream-size fields report a 13-byte header (5-byte TLS header and 8-byte explicit nonce), 16-byte GCM trailer, 16,384-byte maximum plaintext, four buffers, and a block size of 1.

`EncryptMessage` and `DecryptMessage` use stream header, data and trailer buffers, including the admitted missing/extra-buffer reporting for fragmented or concatenated records. `ApplyControlToken` supports shutdown; `DeleteSecurityContext`, `FreeCredentialsHandle` and `FreeContextBuffer` release their respective objects. The transport is the guest caller's responsibility. The secure-channel engine itself opens no sockets. TLS 1.0/1.1/1.3, client-certificate authentication, renegotiation, resumption, ALPN, external credential providers and certificate revocation are outside the profile.

Public protocol and ABI references: [RFC 5246](https://www.rfc-editor.org/rfc/rfc5246), [RFC 5289](https://www.rfc-editor.org/rfc/rfc5289), [InitializeSecurityContext (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/initializesecuritycontext--schannel), [AcceptSecurityContext (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/acceptsecuritycontext--schannel), [EncryptMessage (Schannel)](https://learn.microsoft.com/en-us/windows/win32/secauthn/encryptmessage--schannel).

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

The final native ARM64 core TLS test suite passed 19 tests with no ignored tests. It covers DER admission, RSA and P-256 known-answer vectors, certificate paths and hostname matching, signed-data verification, Authenticode digest ranges, TLS PRF and AES-GCM vectors, RSA/ECDSA handshake and record loopbacks, and fixed-budget parser robustness checks. The original PE32+ witness passed its four configured startup runs, including both DBT quanta, the interpreter, and a separate expired Authenticode clock. All four generated PE files reproduced byte-for-byte. These are local synthetic class A results. Independent campaign acceptance and interoperability against an independent TLS stack remain unverified. This CPU-only surface has no GPU evidence.
