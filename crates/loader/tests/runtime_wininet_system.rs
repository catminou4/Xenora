// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic guest calls for `wininet`, `comdlg32`, `powrprof`, `netapi32`,
//! `userenv` and `wtsapi32`. Expectations use Microsoft's public contracts and
//! RFC 3986 / RFC 6265. The HTTP case talks to a real loopback socket created
//! by the test; every other case uses guest memory only.

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use support::{Guest, SCRATCH};

const WININET: &str = "wininet.dll";
const COMDLG: &str = "comdlg32.dll";
const POWRPROF: &str = "powrprof.dll";
const NETAPI: &str = "netapi32.dll";
const USERENV: &str = "userenv.dll";
const WTSAPI: &str = "wtsapi32.dll";

const IMPORTS: &[(&str, &str)] = &[
    ("kernel32.dll", "GetLastError"),
    (WININET, "InternetOpenW"),
    (WININET, "InternetOpenUrlW"),
    (WININET, "InternetCloseHandle"),
    (WININET, "InternetCrackUrlW"),
    (WININET, "InternetCreateUrlW"),
    (WININET, "InternetCombineUrlW"),
    (WININET, "InternetSetCookieW"),
    (WININET, "InternetGetCookieW"),
    (WININET, "HttpQueryInfoW"),
    (WININET, "InternetReadFile"),
    (WININET, "InternetQueryDataAvailable"),
    (WININET, "InternetSetFilePointer"),
    (WININET, "InternetConnectW"),
    (WININET, "HttpOpenRequestW"),
    (WININET, "InternetCanonicalizeUrlW"),
    (WININET, "InternetGetConnectedState"),
    (COMDLG, "GetOpenFileNameW"),
    (COMDLG, "CommDlgExtendedError"),
    (POWRPROF, "IsPwrSuspendAllowed"),
    (POWRPROF, "CallNtPowerInformation"),
    (NETAPI, "NetApiBufferAllocate"),
    (NETAPI, "NetApiBufferFree"),
    (USERENV, "GetProfilesDirectoryW"),
    (USERENV, "CreateEnvironmentBlock"),
    (USERENV, "DestroyEnvironmentBlock"),
    (WTSAPI, "WTSGetActiveConsoleSessionId"),
    (WTSAPI, "WTSEnumerateSessionsW"),
    (WTSAPI, "WTSFreeMemory"),
    ("urlmon.dll", "FindMimeFromData"),
    ("urlmon.dll", "IsValidURL"),
    ("urlmon.dll", "CoInternetParseUrl"),
    ("urlmon.dll", "URLDownloadToFileW"),
    ("ole32.dll", "CoTaskMemFree"),
];

fn wide(guest: &mut Guest, address: u64, text: &str) {
    let mut bytes = Vec::new();
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    guest.memory.write_bytes(address, &bytes).unwrap();
}

fn read_wide(guest: &Guest, address: u64, limit: usize) -> String {
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = guest.u16_at(address + 2 * index as u64);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

#[test]
fn wininet_url_components_round_trip() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let url = SCRATCH;
    let record = SCRATCH + 0x100;
    let scheme = SCRATCH + 0x200;
    let host = SCRATCH + 0x260;
    let user = SCRATCH + 0x2E0;
    let password = SCRATCH + 0x320;
    let path = SCRATCH + 0x360;
    let extra = SCRATCH + 0x420;
    wide(
        &mut guest,
        url,
        "http://alice:secret@example.com:8080/a/b?q=1#frag",
    );
    guest.memory.write_bytes(record, &[0; 104]).unwrap();
    guest.memory.write_u32(record, 104).unwrap();
    guest.memory.write_u64(record + 8, scheme).unwrap();
    guest.memory.write_u32(record + 16, 32).unwrap();
    guest.memory.write_u64(record + 24, host).unwrap();
    guest.memory.write_u32(record + 32, 64).unwrap();
    guest.memory.write_u64(record + 40, user).unwrap();
    guest.memory.write_u32(record + 48, 32).unwrap();
    guest.memory.write_u64(record + 56, password).unwrap();
    guest.memory.write_u32(record + 64, 32).unwrap();
    guest.memory.write_u64(record + 72, path).unwrap();
    guest.memory.write_u32(record + 80, 96).unwrap();
    guest.memory.write_u64(record + 88, extra).unwrap();
    guest.memory.write_u32(record + 96, 64).unwrap();
    assert_eq!(guest.call("InternetCrackUrlW", &[url, record, 0, 0]), 1);
    assert_eq!(read_wide(&guest, scheme, 32), "http");
    assert_eq!(read_wide(&guest, host, 64), "example.com");
    assert_eq!(read_wide(&guest, user, 32), "alice");
    assert_eq!(read_wide(&guest, password, 32), "secret");
    assert_eq!(read_wide(&guest, path, 96), "/a/b");
    assert_eq!(read_wide(&guest, extra, 64), "?q=1#frag");
    assert_eq!(guest.u16_at(record + 36), 8080);
}

#[test]
fn wininet_canonicalizes_and_combines() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let base = SCRATCH;
    let relative = SCRATCH + 0x100;
    let output = SCRATCH + 0x200;
    let length = SCRATCH + 0x300;
    wide(&mut guest, base, "http://example.com/a/b");
    wide(&mut guest, relative, "../c");
    guest.memory.write_u32(length, 64).unwrap();
    let combined = guest.call("InternetCombineUrlW", &[base, relative, output, length, 0]);
    assert_eq!(combined, 1, "last error {}", guest.error());
    assert_eq!(read_wide(&guest, output, 64), "http://example.com/c");

    let record = SCRATCH + 0x400;
    let scheme = SCRATCH + 0x480;
    let host = SCRATCH + 0x4A0;
    let path = SCRATCH + 0x500;
    guest.memory.write_bytes(record, &[0; 104]).unwrap();
    guest.memory.write_u64(record + 8, scheme).unwrap();
    guest.memory.write_u32(record + 16, 32).unwrap();
    guest.memory.write_u64(record + 24, host).unwrap();
    guest.memory.write_u32(record + 32, 64).unwrap();
    guest.memory.write_u64(record + 72, path).unwrap();
    guest.memory.write_u32(record + 80, 64).unwrap();
    wide(&mut guest, scheme, "http");
    wide(&mut guest, host, "example.com");
    wide(&mut guest, path, "/a b");
    guest.memory.write_u32(record, 104).unwrap();
    guest.memory.write_u32(length, 64).unwrap();
    assert_eq!(
        guest.call("InternetCreateUrlW", &[record, 0x8000_0000, output, length]),
        1
    );
    assert_eq!(read_wide(&guest, output, 64), "http://example.com/a%20b");
}

#[test]
fn wininet_connect_and_open_request() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let session = guest.call("InternetOpenW", &[0, 0, 0, 0]);
    assert_ne!(session, 0);
    let host = SCRATCH;
    wide(&mut guest, host, "127.0.0.1");
    let connect = guest.call("InternetConnectW", &[session, host, 80, 0, 0, 1, 0, 0]);
    assert_ne!(connect, 0, "last error {}", guest.error());
    let verb = SCRATCH + 0x100;
    let object = SCRATCH + 0x200;
    wide(&mut guest, verb, "GET");
    wide(&mut guest, object, "/x");
    let request = guest.call("HttpOpenRequestW", &[connect, verb, object, 0, 0, 0, 0, 0]);
    assert_ne!(request, 0, "last error {}", guest.error());
    guest.call("InternetCloseHandle", &[request]);
    guest.call("InternetCloseHandle", &[connect]);
    guest.call("InternetCloseHandle", &[session]);

    let url = SCRATCH + 0x300;
    let output = SCRATCH + 0x400;
    let length = SCRATCH + 0x500;
    wide(&mut guest, url, "http://example.com/a b");
    guest.memory.write_u32(length, 64).unwrap();
    assert_eq!(
        guest.call(
            "InternetCanonicalizeUrlW",
            &[url, output, length, 0x8000_0000]
        ),
        1
    );
    assert_eq!(read_wide(&guest, output, 64), "http://example.com/a%20b");

    let flags = SCRATCH + 0x600;
    guest.memory.write_u32(flags, 0).unwrap();
    assert_eq!(guest.call("InternetGetConnectedState", &[flags, 0]), 1);
    assert_eq!(guest.u32_at(flags), 0x42);
}

#[test]
fn wininet_cookie_jar_round_trip() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let url = SCRATCH;
    let output = SCRATCH + 0x100;
    let length = SCRATCH + 0x300;
    wide(&mut guest, url, "http://example.com/dir/page");
    wide(&mut guest, SCRATCH + 0x80, "sid=abc; Path=/dir");
    assert_eq!(
        guest.call("InternetSetCookieW", &[url, 0, SCRATCH + 0x80]),
        1
    );
    guest.memory.write_u32(length, 64).unwrap();
    assert_eq!(
        guest.call("InternetGetCookieW", &[url, 0, output, length]),
        1
    );
    assert_eq!(read_wide(&guest, output, 64), "sid=abc");
}

#[test]
fn wininet_reads_chunked_loopback_response() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let thread = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut request = [0u8; 2048];
        let _ = stream.read(&mut request);
        let response = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: text/plain\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Set-Cookie: sid=abc; Path=/\r\n",
            "\r\n",
            "5\r\nhello\r\n",
            "6\r\n world\r\n",
            "0\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).unwrap();
    });
    let mut guest = Guest::new(IMPORTS, &[]);
    let url = SCRATCH;
    wide(&mut guest, url, &format!("http://127.0.0.1:{port}/index"));
    let session = guest.call("InternetOpenW", &[0, 0, 0, 0]);
    assert_ne!(session, 0);
    let request = guest.call("InternetOpenUrlW", &[session, url, 0, 0, 0, 0]);
    assert_ne!(request, 0);
    let status = SCRATCH + 0x100;
    let status_len = SCRATCH + 0x108;
    guest.memory.write_u32(status_len, 4).unwrap();
    assert_eq!(
        guest.call(
            "HttpQueryInfoW",
            &[request, 19 | 0x2000_0000, status, status_len, 0]
        ),
        1
    );
    assert_eq!(guest.u32_at(status), 200);
    let available = SCRATCH + 0x140;
    assert_eq!(
        guest.call("InternetQueryDataAvailable", &[request, available, 0, 0]),
        1
    );
    assert_eq!(guest.u32_at(available), 11);
    let position = SCRATCH + 0x148;
    assert_eq!(
        guest.call("InternetSetFilePointer", &[request, 0, 0, position, 0]),
        0
    );
    assert_eq!(guest.u32_at(position), 0);
    let body = SCRATCH + 0x200;
    let read = SCRATCH + 0x300;
    assert_eq!(
        guest.call("InternetReadFile", &[request, body, 64, read]),
        1
    );
    assert_eq!(guest.u32_at(read), 11);
    let mut bytes = [0u8; 11];
    guest.memory.read_bytes(body, &mut bytes).unwrap();
    assert_eq!(&bytes, b"hello world");
    guest.memory.write_u32(status_len, 4).unwrap();
    let query = guest.call("HttpQueryInfoW", &[request, 20, status, status_len, 0]);
    assert_eq!(query, 1, "last error {}", guest.error());
    assert_eq!(read_wide(&guest, status, 4), "OK");
    guest.call("InternetCloseHandle", &[request]);
    guest.call("InternetCloseHandle", &[session]);
    thread.join().unwrap();
}

#[test]
fn comdlg_open_multiselect_uses_the_synthetic_choice_list() {
    let mut guest = Guest::new(IMPORTS, &[]);
    guest
        .state
        .set_dialog_config("open=C:\\dir\\one.txt\nopen=C:\\dir\\two.txt\n");
    let record = SCRATCH;
    let file = SCRATCH + 0x200;
    guest.memory.write_bytes(record, &[0; 152]).unwrap();
    guest.memory.write_u32(record, 152).unwrap();
    guest.memory.write_u64(record + 48, file).unwrap();
    guest.memory.write_u32(record + 56, 128).unwrap();
    guest.memory.write_u32(record + 96, 0x200).unwrap();
    assert_eq!(guest.call("GetOpenFileNameW", &[record]), 1);
    assert_eq!(read_wide(&guest, file, 128), "C:\\dir\\");
    let offset = guest.u16_at(record + 100) as u64;
    assert_eq!(read_wide(&guest, file + 2 * offset, 32), "one.txt");
    assert!(guest.u16_at(record + 102) as u64 > offset);

    guest.memory.write_u32(record, 100).unwrap();
    assert_eq!(guest.call("GetOpenFileNameW", &[record]), 0);
    assert_eq!(guest.error(), 87);
    assert_eq!(guest.call("CommDlgExtendedError", &[]), 1);
}

#[test]
fn urlmon_mime_parse_and_file_download() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let url = SCRATCH;
    wide(&mut guest, url, "http://example.com:8080/a?b#c");
    assert_eq!(guest.call("IsValidURL", &[0, url, 0]), 1);

    let result = SCRATCH + 0x100;
    let length = SCRATCH + 0x300;
    assert_eq!(
        guest.call("CoInternetParseUrl", &[url, 1, 0, result, 32, length, 0]),
        0
    );
    assert_eq!(read_wide(&guest, result, 32), "example.com");

    let data = SCRATCH + 0x400;
    guest.memory.write_bytes(data, b"hello").unwrap();
    let mime_out = SCRATCH + 0x500;
    guest.memory.write_u64(mime_out, 0).unwrap();
    assert_eq!(
        guest.call("FindMimeFromData", &[0, 0, data, 5, 0, 0, mime_out, 0]),
        0
    );
    let mime = guest.u64_at(mime_out);
    assert_ne!(mime, 0);
    assert_eq!(read_wide(&guest, mime, 32), "text/plain");
    guest.call("CoTaskMemFree", &[mime]);

    guest.state.write_drive_file("C:\\in.txt", b"downloaded");
    let source = SCRATCH + 0x600;
    let target = SCRATCH + 0x700;
    wide(&mut guest, source, "file:///C:/in.txt");
    wide(&mut guest, target, "C:\\out.txt");
    assert_eq!(
        guest.call("URLDownloadToFileW", &[0, source, target, 0, 0]),
        0
    );
    assert_eq!(
        guest.state.file_contents("C:\\out.txt").as_deref(),
        Some(b"downloaded".as_slice())
    );
}

#[test]
fn system_services_expose_deterministic_synthetic_facts() {
    let mut guest = Guest::new(IMPORTS, &[]);
    assert_eq!(guest.call("IsPwrSuspendAllowed", &[]), 1);
    let capabilities = SCRATCH;
    assert_eq!(
        guest.call("CallNtPowerInformation", &[4, 0, 0, capabilities, 76]),
        0
    );
    assert_eq!(guest.u16_at(capabilities + 10) & 0xFF, 1);
    assert_eq!(guest.u16_at(capabilities + 11) & 0xFF, 1);
    assert_eq!(guest.u16_at(capabilities + 13) & 0xFF, 1);
    assert_eq!(guest.call("WTSGetActiveConsoleSessionId", &[]), 0);

    let sessions = SCRATCH + 0x600;
    let count = SCRATCH + 0x608;
    guest.memory.write_u64(sessions, 0).unwrap();
    guest.memory.write_u32(count, 0).unwrap();
    assert_eq!(
        guest.call("WTSEnumerateSessionsW", &[0, 0, 1, sessions, count]),
        1
    );
    assert_eq!(guest.u32_at(count), 1);
    assert_ne!(guest.u64_at(sessions), 0);
    guest.call("WTSFreeMemory", &[guest.u64_at(sessions)]);

    let block_pointer = SCRATCH;
    guest.memory.write_u64(block_pointer, 0).unwrap();
    assert_eq!(guest.call("NetApiBufferAllocate", &[16, block_pointer]), 0);
    let block = guest.u64_at(block_pointer);
    assert_ne!(block, 0);
    assert_eq!(guest.call("NetApiBufferFree", &[block]), 0);

    guest.memory.write_u32(SCRATCH + 0x100, 64).unwrap();
    assert_eq!(
        guest.call("GetProfilesDirectoryW", &[SCRATCH + 0x200, SCRATCH + 0x100]),
        1
    );
    assert_eq!(read_wide(&guest, SCRATCH + 0x200, 64), "C:\\Users");

    guest.memory.write_u64(SCRATCH + 0x300, 0).unwrap();
    assert_eq!(
        guest.call("CreateEnvironmentBlock", &[SCRATCH + 0x300, 0, 0]),
        1
    );
    let environment = guest.u64_at(SCRATCH + 0x300);
    assert_ne!(environment, 0);
    assert_eq!(guest.call("DestroyEnvironmentBlock", &[environment]), 1);
}

#[test]
fn guest_wininet_options_and_connection_state() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (WININET, "InternetOpenW"),
        (WININET, "InternetCloseHandle"),
        (WININET, "InternetAttemptConnect"),
        (WININET, "InternetCheckConnectionW"),
        (WININET, "InternetGetConnectedState"),
        (WININET, "InternetQueryOptionW"),
        (WININET, "InternetSetOptionW"),
        (WININET, "InternetSetStatusCallbackW"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    assert_eq!(guest.call("InternetAttemptConnect", &[0]), 0);
    let loopback = SCRATCH;
    let remote = SCRATCH + 0x200;
    wide(&mut guest, loopback, "http://127.0.0.1/");
    wide(&mut guest, remote, "http://example.com/");
    assert_eq!(guest.call("InternetCheckConnectionW", &[loopback, 0, 0]), 1);
    assert_eq!(guest.call("InternetCheckConnectionW", &[remote, 0, 0]), 0);
    assert_eq!(guest.error(), 12029);

    let flags = SCRATCH + 0x300;
    guest.memory.write_u32(flags, 0).unwrap();
    assert_eq!(guest.call("InternetGetConnectedState", &[flags, 0]), 1);
    assert_eq!(guest.u32_at(flags), 0x42);

    let session = guest.call("InternetOpenW", &[0, 0, 0, 0]);
    assert_ne!(session, 0);
    let value = SCRATCH + 0x400;
    let length = SCRATCH + 0x408;
    guest.memory.write_u64(value, 0x1234_5678).unwrap();
    assert_eq!(
        guest.call("InternetSetOptionW", &[session, 45, value, 8]),
        1
    );
    guest.memory.write_u64(value, 0).unwrap();
    guest.memory.write_u32(length, 8).unwrap();
    assert_eq!(
        guest.call("InternetQueryOptionW", &[session, 45, value, length]),
        1
    );
    assert_eq!(guest.u64_at(value), 0x1234_5678);
    assert_eq!(guest.u32_at(length), 8);
    assert_eq!(guest.call("InternetSetStatusCallbackW", &[session, 0]), 0);
    assert_eq!(guest.error(), 12006);
    guest.call("InternetCloseHandle", &[session]);
}

#[test]
fn guest_wininet_stubs_fail_as_unsupported() {
    const STUBS: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (WININET, "HttpSendRequestExW"),
        (WININET, "HttpSendRequestExA"),
        (WININET, "HttpEndRequestW"),
        (WININET, "HttpEndRequestA"),
        (WININET, "InternetReadFileExA"),
        (WININET, "InternetReadFileExW"),
        (WININET, "InternetWriteFile"),
        (WININET, "InternetSetCookieExW"),
        (WININET, "InternetSetCookieExA"),
        (WININET, "InternetGetCookieExW"),
        (WININET, "InternetGetCookieExA"),
        (WININET, "CreateUrlCacheEntryW"),
        (WININET, "CreateUrlCacheEntryA"),
        (WININET, "CommitUrlCacheEntryW"),
        (WININET, "CommitUrlCacheEntryA"),
        (WININET, "RetrieveUrlCacheEntryFileW"),
        (WININET, "RetrieveUrlCacheEntryFileA"),
        (WININET, "UnlockUrlCacheEntryFileW"),
        (WININET, "UnlockUrlCacheEntryFileA"),
        (WININET, "FindFirstUrlCacheEntryW"),
        (WININET, "FindFirstUrlCacheEntryA"),
        (WININET, "FindNextUrlCacheEntryW"),
        (WININET, "FindNextUrlCacheEntryA"),
        (WININET, "FindCloseUrlCache"),
        (WININET, "DeleteUrlCacheEntryW"),
        (WININET, "DeleteUrlCacheEntryA"),
        (WININET, "GetUrlCacheEntryInfoW"),
        (WININET, "GetUrlCacheEntryInfoA"),
        (WININET, "FtpOpenFileW"),
        (WININET, "FtpOpenFileA"),
        (WININET, "FtpGetFileW"),
        (WININET, "FtpGetFileA"),
        (WININET, "FtpPutFileW"),
        (WININET, "FtpPutFileA"),
        (WININET, "FtpFindFirstFileW"),
        (WININET, "FtpFindFirstFileA"),
        (WININET, "InternetFindNextFileW"),
        (WININET, "InternetFindNextFileA"),
        (WININET, "FtpSetCurrentDirectoryW"),
        (WININET, "FtpSetCurrentDirectoryA"),
        (WININET, "FtpGetCurrentDirectoryW"),
        (WININET, "FtpGetCurrentDirectoryA"),
        (WININET, "FtpCreateDirectoryW"),
        (WININET, "FtpCreateDirectoryA"),
        (WININET, "FtpRemoveDirectoryW"),
        (WININET, "FtpRemoveDirectoryA"),
        (WININET, "FtpDeleteFileW"),
        (WININET, "FtpDeleteFileA"),
        (WININET, "FtpRenameFileW"),
        (WININET, "FtpRenameFileA"),
        (WININET, "FtpGetFileSize"),
        (WININET, "FtpCommandW"),
        (WININET, "FtpCommandA"),
    ];
    let mut guest = Guest::new(STUBS, &[]);
    for (_, symbol) in STUBS.iter().skip(1) {
        assert_eq!(guest.call(symbol, &[0; 8]), 0, "{symbol}");
        assert_eq!(guest.error(), 12044, "{symbol}");
    }
}

#[test]
fn guest_urlmon_combines_and_caches() {
    const EXTRA: &[(&str, &str)] = &[
        ("urlmon.dll", "CoInternetCombineUrl"),
        ("urlmon.dll", "CoInternetCompareUrl"),
        ("urlmon.dll", "ObtainUserAgentString"),
        ("urlmon.dll", "URLDownloadToCacheFileW"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    let base = SCRATCH;
    let relative = SCRATCH + 0x100;
    let output = SCRATCH + 0x200;
    let length = SCRATCH + 0x400;
    wide(&mut guest, base, "http://example.com/a/b");
    wide(&mut guest, relative, "../c");
    guest.memory.write_u32(length, 64).unwrap();
    assert_eq!(
        guest.call(
            "CoInternetCombineUrl",
            &[base, relative, 0, output, 64, length, 0]
        ),
        0
    );
    assert_eq!(read_wide(&guest, output, 64), "http://example.com/c");

    let first = SCRATCH + 0x500;
    let second = SCRATCH + 0x600;
    let third = SCRATCH + 0x700;
    wide(&mut guest, first, "http://EXAMPLE.com/a");
    wide(&mut guest, second, "http://example.com/a");
    wide(&mut guest, third, "http://example.com/b");
    assert_eq!(guest.call("CoInternetCompareUrl", &[first, second, 0]), 0);
    assert_eq!(guest.call("CoInternetCompareUrl", &[first, third, 0]), 1);

    let agent = SCRATCH + 0x800;
    guest.memory.write_u32(length, 64).unwrap();
    assert_eq!(guest.call("ObtainUserAgentString", &[0, agent, length]), 0);
    let mut agent_bytes = [0u8; 64];
    guest.memory.read_bytes(agent, &mut agent_bytes).unwrap();
    assert!(agent_bytes.starts_with(b"Xenora"));

    guest.state.write_drive_file("C:\\in.txt", b"downloaded");
    let source = SCRATCH + 0x900;
    wide(&mut guest, source, "file:///C:/in.txt");
    let cache = SCRATCH + 0xA00;
    assert_eq!(
        guest.call("URLDownloadToCacheFileW", &[0, source, cache, 256, 0, 0]),
        0
    );
    assert!(read_wide(&guest, cache, 64).starts_with("C:\\Users\\"));
}

#[test]
fn guest_urlmon_stubs_return_not_implemented() {
    const STUBS: &[(&str, &str)] = &[
        ("urlmon.dll", "CreateURLMoniker"),
        ("urlmon.dll", "CreateURLMonikerEx"),
        ("urlmon.dll", "URLOpenBlockingStreamA"),
        ("urlmon.dll", "URLOpenBlockingStreamW"),
        ("urlmon.dll", "URLOpenStreamA"),
        ("urlmon.dll", "URLOpenStreamW"),
        ("urlmon.dll", "URLOpenPullStreamA"),
        ("urlmon.dll", "URLOpenPullStreamW"),
        ("urlmon.dll", "RegisterBindStatusCallback"),
        ("urlmon.dll", "RevokeBindStatusCallback"),
        ("urlmon.dll", "CreateAsyncBindCtx"),
        ("urlmon.dll", "CoInternetCreateSecurityManager"),
        ("urlmon.dll", "CoInternetCreateZoneManager"),
        ("urlmon.dll", "CoInternetCombineIUri"),
        ("urlmon.dll", "CoInternetIsFeatureEnabled"),
        ("urlmon.dll", "CoInternetSetFeatureEnabled"),
    ];
    let mut guest = Guest::new(STUBS, &[]);
    for (_, symbol) in STUBS {
        assert_eq!(guest.call(symbol, &[0; 8]), 0x8000_4001, "{symbol}");
    }
}

#[test]
fn guest_netapi_enumeration_and_shares() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (NETAPI, "NetShareEnum"),
        (NETAPI, "NetLocalGroupEnum"),
        (NETAPI, "NetGetJoinInformation"),
        (NETAPI, "NetStatisticsGet"),
        (NETAPI, "DsGetDcNameW"),
        (NETAPI, "NetApiBufferFree"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    let output = SCRATCH + 0x100;
    let entries = SCRATCH + 0x108;
    let total = SCRATCH + 0x10C;
    let resume = SCRATCH + 0x110;
    assert_eq!(
        guest.call(
            "NetShareEnum",
            &[0, 1, output, 0xFFFF_FFFF, entries, total, resume]
        ),
        0
    );
    assert_eq!(guest.u64_at(output), 0);
    assert_eq!(guest.u32_at(entries), 0);

    guest.memory.write_u64(output, 0).unwrap();
    assert_eq!(
        guest.call(
            "NetLocalGroupEnum",
            &[0, 1, output, 0xFFFF_FFFF, entries, total, resume]
        ),
        0
    );
    assert_eq!(guest.u32_at(entries), 1);
    let groups = guest.u64_at(output);
    assert_ne!(groups, 0);
    assert_eq!(guest.call("NetApiBufferFree", &[groups]), 0);

    let name = SCRATCH + 0x200;
    let kind = SCRATCH + 0x208;
    assert_eq!(guest.call("NetGetJoinInformation", &[0, name, kind]), 0);
    assert_eq!(guest.u32_at(kind), 3);
    let domain = guest.u64_at(name);
    assert_ne!(domain, 0);
    assert_eq!(guest.call("NetApiBufferFree", &[domain]), 0);

    let server = SCRATCH + 0x300;
    let service = SCRATCH + 0x380;
    wide(&mut guest, server, "\\\\server");
    wide(&mut guest, service, "LanmanWorkstation");
    guest.memory.write_u64(output, 0).unwrap();
    assert_eq!(
        guest.call("NetStatisticsGet", &[server, service, 0, 0, output]),
        0
    );
    let stats = guest.u64_at(output);
    assert_ne!(stats, 0);
    assert_eq!(guest.call("NetApiBufferFree", &[stats]), 0);

    let workstation = SCRATCH + 0x400;
    wide(&mut guest, workstation, "XENORA");
    guest.memory.write_u64(output, 0).unwrap();
    assert_eq!(
        guest.call("DsGetDcNameW", &[0, workstation, 0, 0, 0, output]),
        0
    );
    let dc = guest.u64_at(output);
    assert_ne!(dc, 0);
    assert_eq!(guest.call("NetApiBufferFree", &[dc]), 0);
}

#[test]
fn guest_powrprof_schemes_and_values() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (POWRPROF, "GetActivePwrScheme"),
        (POWRPROF, "SetActivePwrScheme"),
        (POWRPROF, "PowerGetActiveScheme"),
        (POWRPROF, "PowerSetActiveScheme"),
        (POWRPROF, "PowerReadACValueIndex"),
        (POWRPROF, "PowerWriteACValueIndex"),
        (POWRPROF, "PowerRegisterSuspendResumeNotification"),
        (POWRPROF, "PowerUnregisterSuspendResumeNotification"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    let scheme = SCRATCH + 0x100;
    assert_eq!(guest.call("GetActivePwrScheme", &[scheme]), 1);
    assert_eq!(guest.u32_at(scheme), 0);
    assert_eq!(guest.call("SetActivePwrScheme", &[2, 0, 0]), 1);
    assert_eq!(guest.call("GetActivePwrScheme", &[scheme]), 1);
    assert_eq!(guest.u32_at(scheme), 2);

    let guid = SCRATCH + 0x108;
    guest.memory.write_u64(guid, 0).unwrap();
    assert_eq!(guest.call("PowerGetActiveScheme", &[0, guid]), 0);
    let pointer = guest.u64_at(guid);
    assert_ne!(pointer, 0);
    assert_eq!(guest.u32_at(pointer), 3);
    assert_eq!(guest.call("PowerSetActiveScheme", &[0, pointer]), 0);

    let subgroup = SCRATCH + 0x200;
    let setting = SCRATCH + 0x220;
    guest.memory.write_bytes(subgroup, &[0x22; 16]).unwrap();
    guest.memory.write_bytes(setting, &[0x33; 16]).unwrap();
    let value = SCRATCH + 0x240;
    assert_eq!(
        guest.call(
            "PowerWriteACValueIndex",
            &[0, pointer, subgroup, setting, 7]
        ),
        0
    );
    guest.memory.write_u32(value, 0).unwrap();
    assert_eq!(
        guest.call(
            "PowerReadACValueIndex",
            &[0, pointer, subgroup, setting, value]
        ),
        0
    );
    assert_eq!(guest.u32_at(value), 7);

    let recipient = SCRATCH + 0x300;
    let registration = SCRATCH + 0x308;
    assert_eq!(
        guest.call(
            "PowerRegisterSuspendResumeNotification",
            &[0, recipient, registration]
        ),
        0
    );
    let handle = guest.u64_at(registration);
    assert_ne!(handle, 0);
    assert_eq!(
        guest.call("PowerUnregisterSuspendResumeNotification", &[handle]),
        0
    );
}

#[test]
fn guest_userenv_profiles_and_environment() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (USERENV, "GetUserProfileDirectoryW"),
        (USERENV, "GetProfileType"),
        (USERENV, "LoadUserProfileW"),
        (USERENV, "UnloadUserProfile"),
        (USERENV, "ExpandEnvironmentStringsForUserW"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    let token = 0x999;
    let info = SCRATCH + 0x100;
    let name = SCRATCH + 0x180;
    guest.memory.write_bytes(info, &[0; 56]).unwrap();
    guest.memory.write_u32(info, 56).unwrap();
    guest.memory.write_u64(info + 8, name).unwrap();
    wide(&mut guest, name, "Guest");
    assert_eq!(guest.call("LoadUserProfileW", &[token, info]), 1);
    let profile = guest.u64_at(info + 48);
    assert_ne!(profile, 0);

    let directory = SCRATCH + 0x200;
    let size = SCRATCH + 0x300;
    guest.memory.write_u32(size, 64).unwrap();
    assert_eq!(
        guest.call("GetUserProfileDirectoryW", &[profile, directory, size]),
        1
    );
    assert!(read_wide(&guest, directory, 64).starts_with("C:\\Users"));

    let kind = SCRATCH + 0x308;
    assert_eq!(guest.call("GetProfileType", &[kind]), 1);
    assert_eq!(guest.u32_at(kind), 0);

    let source = SCRATCH + 0x400;
    let expanded = SCRATCH + 0x500;
    wide(&mut guest, source, "%USERNAME%");
    assert_eq!(
        guest.call(
            "ExpandEnvironmentStringsForUserW",
            &[token, source, expanded, 64]
        ),
        1
    );
    assert_eq!(guest.call("UnloadUserProfile", &[token, profile]), 1);
}

#[test]
fn guest_wtsapi_session_queries() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (WTSAPI, "WTSQuerySessionInformationW"),
        (WTSAPI, "WTSFreeMemory"),
        (WTSAPI, "WTSRegisterSessionNotification"),
        (WTSAPI, "WTSUnRegisterSessionNotification"),
        (WTSAPI, "WTSQueryUserToken"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    let buffer = SCRATCH + 0x100;
    let bytes = SCRATCH + 0x108;
    guest.memory.write_u64(buffer, 0).unwrap();
    guest.memory.write_u32(bytes, 0).unwrap();
    assert_eq!(
        guest.call("WTSQuerySessionInformationW", &[0, 0, 5, buffer, bytes]),
        1
    );
    let name = guest.u64_at(buffer);
    assert_ne!(name, 0);
    assert!(guest.u32_at(bytes) > 0);
    guest.call("WTSFreeMemory", &[name]);
    assert_eq!(
        guest.call("WTSQuerySessionInformationW", &[0, 9, 5, buffer, bytes]),
        0
    );
    assert_eq!(guest.error(), 87);

    assert_eq!(
        guest.call("WTSRegisterSessionNotification", &[0x1234, 0]),
        1
    );
    assert_eq!(guest.call("WTSUnRegisterSessionNotification", &[0x1234]), 1);
    assert_eq!(guest.call("WTSUnRegisterSessionNotification", &[0x1234]), 0);

    let token = SCRATCH + 0x200;
    guest.memory.write_u64(token, 0).unwrap();
    assert_eq!(guest.call("WTSQueryUserToken", &[0, token]), 0);
    assert_eq!(guest.error(), 1314);
}

#[test]
fn comdlg_save_title_and_choices() {
    const EXTRA: &[(&str, &str)] = &[
        ("kernel32.dll", "GetLastError"),
        (COMDLG, "GetSaveFileNameW"),
        (COMDLG, "GetFileTitleW"),
        (COMDLG, "ChooseColorW"),
        (COMDLG, "ChooseFontW"),
        (COMDLG, "CommDlgExtendedError"),
    ];
    let mut guest = Guest::new(EXTRA, &[]);
    guest
        .state
        .set_dialog_config("save=C:\\dir\\out.txt\ncolor=00010203\nfont=Consolas\n");
    let record = SCRATCH;
    let file = SCRATCH + 0x200;
    guest.memory.write_bytes(record, &[0; 152]).unwrap();
    guest.memory.write_u32(record, 152).unwrap();
    guest.memory.write_u64(record + 48, file).unwrap();
    guest.memory.write_u32(record + 56, 128).unwrap();
    assert_eq!(guest.call("GetSaveFileNameW", &[record]), 1);
    assert_eq!(read_wide(&guest, file, 128), "C:\\dir\\out.txt");

    let path = SCRATCH + 0x300;
    let title = SCRATCH + 0x400;
    wide(&mut guest, path, "C:\\dir\\readme.txt");
    assert_eq!(guest.call("GetFileTitleW", &[path, title, 64]), 6);
    assert_eq!(read_wide(&guest, title, 64), "readme");

    let color = SCRATCH + 0x500;
    guest.memory.write_bytes(color, &[0; 72]).unwrap();
    guest.memory.write_u32(color, 72).unwrap();
    assert_eq!(guest.call("ChooseColorW", &[color]), 1);
    assert_eq!(guest.u32_at(color + 24), 10_203);

    let font = SCRATCH + 0x600;
    let logfont = SCRATCH + 0x700;
    guest.memory.write_bytes(font, &[0; 88]).unwrap();
    guest.memory.write_u32(font, 88).unwrap();
    guest.memory.write_u64(font + 24, logfont).unwrap();
    assert_eq!(guest.call("ChooseFontW", &[font]), 1);
    assert_eq!(guest.u32_at(logfont), 0xFFFF_FFF0);
    assert_eq!(read_wide(&guest, logfont + 28, 31), "Consolas");
    assert_eq!(guest.call("CommDlgExtendedError", &[]), 0);
}

#[test]
fn comdlg_unsupported_dialogs_fail() {
    const STUBS: &[(&str, &str)] = &[
        (COMDLG, "FindTextW"),
        (COMDLG, "FindTextA"),
        (COMDLG, "ReplaceTextW"),
        (COMDLG, "ReplaceTextA"),
        (COMDLG, "PrintDlgW"),
        (COMDLG, "PrintDlgA"),
        (COMDLG, "PageSetupDlgW"),
        (COMDLG, "PageSetupDlgA"),
    ];
    let mut guest = Guest::new(STUBS, &[]);
    for (_, symbol) in STUBS {
        assert_eq!(guest.call(symbol, &[0]), 0, "{symbol}");
    }
}
