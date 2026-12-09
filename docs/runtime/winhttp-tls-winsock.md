# Secure WinHTTP and Winsock loopback readiness

Xenora's guest networking services model two bounded transports for original public-ABI research fixtures. WinHTTP uses the existing host TCP connector restricted to literal loopback addresses and `localhost`. Winsock uses process-local socket objects and in-memory queues. Both are confined to local research. No external DNS, host trust-store import, proxy, Internet route, or Xbox network behavior is provided.

## Secure WinHTTP

`WinHttpOpenRequest` accepts `WINHTTP_FLAG_SECURE` for HTTPS connections and secure WebSocket upgrades. The HTTP/1.1 and WebSocket framing paths exchange application bytes through a common stream adapter. A secure stream completes a TLS 1.3 or TLS 1.2 handshake using `xenora-tls` before writing HTTP bytes, offers the `http/1.1` application protocol, and uses the TLS engine's authenticated record encryption and decryption throughout the application exchange. Cleartext loopback connections continue through the same existing HTTP and WebSocket parsers.

The client uses the session `ROOT` certificate store and the injected `ServicesState.clock` through the existing Crypt32 trust functions. The peer chain must pass the TLS engine's signature, trust, validity and server-name checks. The session's explicit `Disallowed` certificates also cause rejection. The adapter uses the existing native entropy service for fresh TLS random and ephemeral key material. The [local TLS documentation](tls-x509-sspi.md) describes the certificate profile, cryptographic implementation and limitations in detail.

The security options have a deliberately bounded profile.

- `WINHTTP_OPTION_SECURE_PROTOCOLS` is a session option and defaults to TLS 1.2 and TLS 1.3. A selection must name at least one of them; the documented obsolete bits are accepted beside them and ignored, and an obsolete-only or unknown selection is refused with `ERROR_NOT_SUPPORTED`. A client that offered TLS 1.3 rejects a TLS 1.2 answer carrying the RFC 8446 downgrade sentinel.
- `WINHTTP_OPTION_SECURITY_FLAGS` reports the secure and strong flags after a successful handshake. The existing TLS engine's client configuration has no per-error certificate verification policy. The `SECURITY_FLAG_IGNORE_*` controls are refused with `ERROR_NOT_SUPPORTED` to preserve the strict validation path.
- A certificate verification failure is reported as `ERROR_WINHTTP_SECURE_FAILURE` (12175). On an asynchronous request, the status callback receives `WINHTTP_CALLBACK_STATUS_SECURE_FAILURE` with the available error bit for an unknown CA, invalid date, wrong server name, invalid certificate or security-channel failure. The ordinary `REQUEST_ERROR` completion reports the operation and its WinHTTP error. The TLS engine stops at its first detected error, and online revocation checking is outside the profile.
- `WINHTTP_OPTION_SECURITY_CERTIFICATE_STRUCT` supplies the Win64 certificate information layout, with start and expiry times as Windows `FILETIME`, subject and issuer common names in caller-releasable UTF-16 allocations, and the encryption key size in bytes. The unused protocol, signature and encryption algorithm string fields are null. `WINHTTP_OPTION_SECURITY_KEY_BITNESS` reports 128 for AES-128-GCM and 256 for AES-256-GCM and ChaCha20-Poly1305.
- `WINHTTP_OPTION_REDIRECT_POLICY` defaults to disallowing HTTPS-to-HTTP redirects. A secure destination starts a fresh validated TLS handshake. The explicit always-follow policy can allow a redirect to cleartext loopback. Redirect following remains limited to the admitted HTTP methods and redirect responses.

Ordinary HTTP stream teardown, redirects and WebSocket shutdown attempt an authenticated TLS close notification with a bounded write deadline. A received close notification is acknowledged; unauthenticated transport EOF is an error. The WebSocket upgrade transfers the same stream to the existing bounded RFC 6455 implementation. Its synchronous and asynchronous send, receive, shutdown and close operations retain the existing message limits and callback delivery model. The transport still performs I/O on the calling guest thread. An operation already transferring bytes cannot be cancelled, and the existing progress-notification limits remain. Secure connections answer a peer's KeyUpdate and keep its session tickets: one per origin, at most 32, offered once and only while the session trust anchors are unchanged.

Public references for this profile are [WinHTTP option flags](https://learn.microsoft.com/en-us/windows/win32/winhttp/option-flags), [WINHTTP_CERTIFICATE_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winhttp/ns-winhttp-winhttp_certificate_info), [WINHTTP_STATUS_CALLBACK](https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nc-winhttp-winhttp_status_callback), [RFC 5246](https://www.rfc-editor.org/rfc/rfc5246), [RFC 5288](https://www.rfc-editor.org/rfc/rfc5288) and [RFC 6455](https://www.rfc-editor.org/rfc/rfc6455).

## HTTP/1.1 and WebSocket behaviour

These behaviours apply to cleartext and secure loopback requests.

- **Connection reuse.** A session keeps at most eight idle connections and reuses one for the same scheme, host and port after its response was read completely. An idempotent request that finds the reused connection closed is sent once more on a new one; other requests report `ERROR_WINHTTP_CONNECTION_ERROR`. An upgrade request and a redirect take a new connection. `WINHTTP_DISABLE_KEEP_ALIVE` sends `Connection: close`.
- **`Expect: 100-continue`.** The body waits up to one second for the interim response and is then sent. A final status instead leaves the body unsent.
- **Chunked responses and trailers.** `WINHTTP_QUERY_FLAG_TRAILERS` reads custom or raw trailer fields after the whole body has been read.
- **Content decoding.** `WINHTTP_OPTION_DECOMPRESSION` adds `Accept-Encoding` and decodes `gzip` and `deflate` (the zlib format) bodies. The whole body is read and decoded before the first byte is returned, with a 16 MiB limit on each side. An encoded body over the limit fails with `ERROR_OUTOFMEMORY`; a damaged body, or one that decodes past the limit, fails with `ERROR_WINHTTP_INVALID_SERVER_RESPONSE`. Response headers keep describing the encoded message.
- **Cookies.** Each session applies the RFC 6265 storage and retrieval rules to at most 64 cookies of 4,096 bytes, with expiry on the session clock. Nothing is written to disk and there is no public suffix list. `WINHTTP_DISABLE_COOKIES` turns them off for a request.
- **Authentication.** `WinHttpQueryAuthSchemes` lists the schemes of a 401 response, and `WinHttpSetCredentials` supports Basic authentication to the server. Other schemes and proxy credentials report `ERROR_NOT_SUPPORTED`. WinHTTP has no Bearer scheme: an application sends `Authorization: Bearer` itself. A redirect to another origin drops the `Authorization` and `Cookie` headers the application supplied, and any credentials.
- **Timeouts.** Send and receive timeouts elapse on the session clock. The TCP connect timeout is still measured on the host clock.
- **HTTP versions.** Only HTTP/1.1 is spoken. `WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL` accepts zero and refuses HTTP/2 and HTTP/3.
- **WebSocket fragments.** The fragment buffer types send and receive fragmented messages, with control frames allowed between fragments. UTF-8 is checked across fragment boundaries and in close reasons, and the 1 MiB limit applies to the whole message.

Additional references: [RFC 8446](https://www.rfc-editor.org/rfc/rfc8446), [RFC 9112](https://www.rfc-editor.org/rfc/rfc9112), [RFC 9110](https://www.rfc-editor.org/rfc/rfc9110), [RFC 6265](https://www.rfc-editor.org/rfc/rfc6265), [RFC 7617](https://www.rfc-editor.org/rfc/rfc7617), [authentication in WinHTTP](https://learn.microsoft.com/en-us/windows/win32/winhttp/authentication-in-winhttp) and [query info flags](https://learn.microsoft.com/en-us/windows/win32/winhttp/query-info-flags).

## Winsock readiness and event selection

Sockets in a scheduled guest session have a blocking mode. `ioctlsocket(FIONBIO)` changes it, and `FIONREAD` reports the available TCP stream bytes or the total bytes in queued UDP datagrams. A blocking socket operation that would otherwise return `WSAEWOULDBLOCK` parks its guest thread cooperatively when the scheduler is attached, whereas a nonblocking call reports that error immediately. A local connection establishment completes synchronously when possible; no asynchronous host TCP connection is created. Direct import-service calls without an attached scheduler retain the bounded synchronous polling path and cannot switch to blocking.

`WSAPoll` reads and writes 16-byte Win64 `WSAPOLLFD` entries and reports normal readability and writability for the local queues and TCP streams. Disconnection, registered socket errors and invalid descriptors are reported through the corresponding `revents` bits irrespective of the requested read/write mask. A failed TCP connection also reports requested normal writability, and `getsockopt(SO_ERROR)` retrieves and clears the recorded socket error. At least one descriptor must identify a valid socket. An attached scheduler parks the caller for a positive timeout or an indefinite negative timeout and makes it eligible for retry when loopback state changes. The scheduler clock determines finite deadlines. A direct non-scheduled call supports immediate and finite host waits of up to 1,000 milliseconds.

`WSAEventSelect` associates a Win32 event with the socket and forces nonblocking mode. The admitted events are `FD_READ`, `FD_WRITE`, `FD_ACCEPT`, `FD_CONNECT` and `FD_CLOSE`. Read and accept conditions are sampled when armed or re-enabled through the corresponding socket operation. A write notification is posted when the socket becomes writable. Connect and peer-close transitions are recorded, including the available connection error code. An orderly stream close is posted after pending receive bytes have drained. `WSAEnumNetworkEvents` updates the Win64 network-event mask and its corresponding error slots, preserves inactive slots, consumes the record, and resets the associated event while holding the socket state lock. The event handles also work with the ordinary Win32 waits and the non-alertable `WSAWaitForMultipleEvents` subset. Closing a socket or final Winsock cleanup drops the socket's notification state.

Out-of-band data, alertable waits, external sockets and general Windows network-provider behavior remain outside the profile. A saturated UDP queue retains the existing `WSAENOBUFS` behavior. Write-notification rearming after a would-block result is implemented for the TCP stream window. The five readiness service entries generate their Win64 adapters from `crates/loader/runtime/services.txt`.

Public references are [ioctlsocket](https://learn.microsoft.com/en-us/windows/win32/api/winsock/nf-winsock-ioctlsocket), [Winsock IOCTLs](https://learn.microsoft.com/en-us/windows/win32/winsock/winsock-ioctls), [WSAPoll](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsapoll), [WSAEventSelect](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsaeventselect), [WSAEnumNetworkEvents](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsaenumnetworkevents) and [WSAWaitForMultipleEvents](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsawaitformultipleevents).

## Reproduction

The original freestanding PE32+ guest in `fixtures/pe/winhttp-https` is built with native Clang and LLD for guest x86-64. Its integration test runs the guest with the ARM64 dynamic binary translator at scheduler quanta 1 and 64 and the x86-64 interpreter. It uses the original synthetic PKI and localhost ECDHE-ECDSA and ECDHE-RSA TLS peers driven through the existing TLS engine. The peer checks HTTP request bytes, WebSocket masking, negotiated cipher suites and authenticated close notifications. The same TLS engine on both sides limits the evidence to local integration; this does not establish independent TLS interoperability, production security, Windows or Xbox compatibility, or game execution.

```sh
fixtures/pe/winhttp-https/build.sh --check
cargo test --locked -p xenora-loader --test guest_winhttp_https_winsock
```

Local verification on native ARM64 macOS recorded two passing integration tests,
each covering all three guest-engine configurations. The existing WinHTTP,
Winsock, Schannel and runtime-service regression suites also passed with the
explicitly requested `inspection_and_binding_agree_on_damaged_tables` filter.
See `CLAIM-GUEST-WINHTTP-TLS-WINSOCK` for the precise evidence boundary.

### TLS 1.3 witness

`fixtures/pe/winhttp-tls13` reads a chunked gzip response with trailers across a KeyUpdate, reuses the connection, answers a Basic challenge, sends a body after `100 Continue`, resumes from session tickets, exchanges a fragmented WebSocket message with a Ping and refuses a TLS 1.2 downgrade, with synchronous and `WINHTTP_FLAG_ASYNC` handles. It runs on the x86-64 interpreter and the ARM64 translator at quanta 1 and 64. Its peer uses Xenora's own TLS engine, so it shows no interoperability with another implementation. See `CLAIM-GUEST-WINHTTP-TLS13`.

```sh
fixtures/pe/winhttp-tls13/build.sh --check
cargo test --locked -p xenora-loader --test guest_winhttp_tls13 --test runtime_winhttp_http1
```
