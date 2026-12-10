# WinINet, URL, cookie and shell-link core

This page describes the bounded WinINet surface added with the pure
`xenora-win-inet-shell` crate and the guest `wininet.dll`, `comdlg32.dll`,
`powrprof.dll`, `netapi32.dll`, `userenv.dll` and `wtsapi32.dll` modules.

The crate is the testable centre. It has no loader dependency and is checked on
any host. The loader modules own guest memory, handle tables and registration;
they are compiled for the macOS ARM64 target here but were not executed on that
target in this change.

## Pure crate

`crates/win-inet-shell` implements:

| Area | Behaviour | Reference |
| --- | --- | --- |
| URL | Full RFC 3986 split, IPv4/IPv6 literals, relative resolution, dot-segment removal, strict percent encoding, canonical creation and comparison | RFC 3986 |
| Cookies | `Set-Cookie` parsing with three date formats, `Max-Age`, domain/path matching, secure and host-only rules, bounded jar and RFC 6265 selection order | RFC 6265 |
| MIME | Deterministic signature and text sniffing for HTML, XML, JSON, PNG, JPEG, GIF, BMP, WAV, ZIP, PDF, `MZ` and plain text | `FindMimeFromData` flags |
| URL cache | Bounded LRU store with flags, prefix/wildcard search, hit rate, expiry and cleanup | WinINet cache concepts |
| Shell link | Binary `[MS-SHLLINK]` header, ID list, link info, network link, string data and extra-data blocks, byte-exact round trip | `[MS-SHLLINK]` |
| Common dialogs | Exact 152-byte `OPENFILENAME` record, filter and multi-select encoding, `nFileOffset` / `nFileExtension`, title helper and error codes | `commdlg.h` |

`tests/oracle.py` is an independent Python implementation of the URL, cookie,
MIME and `.lnk` formats. `tests/oracle.rs` exchanges TSV/base64/hex cases with
it, so a Rust bug cannot validate itself.

## Guest services

### `wininet.dll`

Implemented in `crates/loader/src/services/wininet.rs`:

- Sessions and connections: `InternetOpenA/W`, `InternetConnectA/W`,
  `InternetCloseHandle`, `InternetAttemptConnect`, `InternetGetConnectedState`,
  `InternetCheckConnectionA/W`.
- HTTP: `InternetOpenUrlA/W`, `HttpOpenRequestA/W`, `HttpAddRequestHeadersA/W`,
  `HttpSendRequestA/W`, `HttpQueryInfoA/W`, `InternetReadFile`,
  `InternetQueryDataAvailable`, `InternetSetFilePointer`.
- URL: `InternetCrackUrlA/W`, `InternetCreateUrlA/W`,
  `InternetCanonicalizeUrlA/W`, `InternetCombineUrlA/W`.
- Cookies: `InternetSetCookieA/W`, `InternetGetCookieA/W`.
- Options: `InternetQueryOptionA/W`, `InternetSetOptionA/W` for the context
  value and decoding flag.

The cleartext transport accepts loopback hosts only (`localhost`, `127.0.0.1`,
`::1`). It writes one HTTP/1.1 request with `Connection: close`, reads a bounded
response, decodes `Content-Length` or chunked bodies, follows 301/302/303/307/308
up to ten hops unless `INTERNET_FLAG_NO_AUTO_REDIRECT` is set, and records
`Set-Cookie` in the process jar.

Not implemented, and registered as explicit `ERROR_INTERNET_NOT_SUPPORTED`
stubs: HTTPS, FTP, request-body streaming (`HttpSendRequestEx`, `HttpEndRequest`,
`InternetReadFileEx`, `InternetWriteFile`), URL-cache entry APIs, cookie `Ex`
forms and status callbacks. gzip/deflate decoding and proxies are absent.
`InternetSetStatusCallbackA/W` fails instead of pretending to install a
callback.

### `urlmon.dll`

Implemented in `crates/loader/src/services/urlmon.rs`:

- `FindMimeFromData` allocates its wide result from the COM task heap, so the
  caller releases it with `CoTaskMemFree` like Windows.
- `IsValidURL`, `CoInternetParseUrlA/W`, `CoInternetCombineUrl` and
  `CoInternetCompareUrl`.
- `ObtainUserAgentString` (the fixed value `Xenora/0.1`).
- `URLDownloadToFileA/W` and `URLDownloadToCacheFileW` for `file://` sources in
  the synthetic VFS and cleartext loopback HTTP. Writes replace the target
  through the synthetic drive; no callback runs.

Monikers, `IStream`, `IBindStatusCallback`, `IUri`, the security manager and the
zone manager are registered as `E_NOTIMPL` stubs. They are not emulated.

### `comdlg32.dll`

`GetOpenFileNameA/W`, `GetSaveFileNameA/W`, `GetFileTitleA/W`,
`CommDlgExtendedError`, `ChooseColorA/W` and `ChooseFontA/W` select from a
deterministic synthetic list:

```text
open=C:\dir\one.txt
open=C:\dir\two.txt
save=C:\dir\out.txt
color=0x00FF0000
font=Consolas
```

A guest writes that text to `C:\Windows\xenora-dialog.ini`; a host test uses
`ServicesState::set_dialog_config`. No modal loop blocks the guest. Invalid
`lStructSize`, filters and buffers return the documented `CDERR_*` / `FNERR_*`
codes. `FindText`, `ReplaceText`, `PrintDlg`, `PrintDlgEx` and `PageSetupDlg`
return `CDERR_DIALOGFAILURE` because no printer or find/replace model exists.

### System DLLs

- `powrprof.dll`: `CallNtPowerInformation` for battery, capabilities, power
  information, processor information and execution state, power scheme
  get/set, AC/DC value indexes and suspend-resume registration. The synthetic
  machine reports AC power, one processor and suspend allowed.
- `netapi32.dll`: a checked NetAPI buffer heap, workstation/server/user
  information, user/group/share enumeration, join information, statistics and
  `DsGetDcNameA/W`, all derived from the guest environment and synthetic
  machine identity.
- `userenv.dll`: profile and all-users/default/profile directories,
  double-null UTF-16 environment blocks, environment expansion for a user,
  profile type and load/unload tracking. No host profile or registry hive is
  touched.
- `wtsapi32.dll`: one active console session, session and process enumeration,
  session information, notification registration, free, active console ID and
  `WTSQueryUserToken` refusing with `ERROR_PRIVILEGE_NOT_HELD`.

## Registration convention

Every symbol of these seven modules is declared in
`crates/loader/runtime/services.txt` with its Win64 signature, one handler in
the module's `handlers` module, its status, failure contract, reference and a
test witness. `xenora-runtime-gen` generates the adapters and metadata in
`crates/loader/src/runtime_table.rs` from that catalog, and
`services.rs::register_standard_services` installs them through
`runtime_table::register`. The earlier direct `ImportRegistry::register` calls
are gone, so the catalog is the only source of truth for these entry points.
Each handler receives typed arguments and a `ServiceContext`; guest state,
memory and TEB reach the module code the same way the direct closure received
them. `winhttp.dll` keeps its direct registration because this change does not
touch it.

## Verification

Passing in this change on native ARM64 macOS:

- `cargo test -p xenora-win-inet-shell` (unit, LNK round-trip and Python
  oracle tests).
- `cargo test -p xenora-loader --test runtime_wininet_system`: 18 passed. The
  tests cover URL components, URL creation, combination and
  canonicalisation, direct connect/request handles, cookies, chunked loopback
  HTTP with `InternetQueryDataAvailable` and `InternetSetFilePointer`,
  options/status/connection queries, the stub refusals, URL MIME and
  downloads, combine/compare/cache, common dialogs, the NetAPI enumerations,
  power schemes and value indexes, user profiles and environment blocks, and
  the WTS session queries.
- `cargo fmt` and `cargo clippy` for the touched crates.

Not verified:

- No `wininet`, `urlmon`, `comdlg32`, `powrprof`, `netapi32`, `userenv` or
  `wtsapi32` call was executed from a real PE witness. The seven tests call the
  services through the same guest dispatch path from a synthetic PE, not from a
  Clang/LLD witness.
- `URLOpenBlockingStream`, monikers, `IBindStatusCallback` and status
  callbacks never run; their absence is explicit.
- `urlmon.dll` monikers, `IBindStatusCallback`, zone/security managers,
  `IShellLink`, PIDLs, `SHFileOperation`, `ShellExecute`, `Shell_NotifyIcon`
  and the three PE32+ witnesses are not implemented. The `urlmon` download
  entry point ignores its callback parameter. No Windows, Xbox or
  commercial-title comparison exists.
- No issue was opened and no commit or pull request was made: `gh` and a
  GitHub credential are absent from this environment.
