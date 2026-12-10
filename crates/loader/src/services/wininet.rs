// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `wininet.dll` URL, cookie and cleartext loopback HTTP services.
//!
//! The transport accepts `http://localhost`, `http://127.0.0.1` and
//! `http://[::1]` only. It performs one HTTP/1.1 exchange with
//! `Connection: close`, follows 301/302/303/307/308 unless
//! `INTERNET_FLAG_NO_AUTO_REDIRECT` is set, decodes chunked bodies, and stores
//! `Set-Cookie` responses in a process-local RFC 6265 jar. HTTPS, FTP, gzip or
//! deflate decoding, status callbacks, proxies and asynchronous I/O are not
//! implemented and fail explicitly. The URL and cookie rules come from
//! `xenora-win-inet-shell`; this module owns guest memory and the handle table.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;
use xenora_win_inet_shell::cookie::CookieJar;
use xenora_win_inet_shell::url::{
    CreateUrl, Url, canonicalize_url, combine_url, create_url, is_loopback_host, parse,
};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INTERNET_OUT_OF_HANDLES: u32 = 12001;
const ERROR_INTERNET_TIMEOUT: u32 = 12002;
const ERROR_INTERNET_INVALID_URL: u32 = 12005;
const ERROR_INTERNET_INVALID_PARAMETER: u32 = ERROR_INVALID_PARAMETER;
const ERROR_INTERNET_UNRECOGNIZED_SCHEME: u32 = 12006;
const ERROR_INTERNET_NAME_NOT_RESOLVED: u32 = 12007;
const ERROR_INTERNET_INVALID_OPTION: u32 = 12009;
const ERROR_INTERNET_INCORRECT_HANDLE_TYPE: u32 = 12018;
const ERROR_INTERNET_INCORRECT_HANDLE_STATE: u32 = 12019;
const ERROR_INTERNET_CANNOT_CONNECT: u32 = 12029;
const ERROR_INTERNET_CONNECTION_ERROR: u32 = 12030;
const ERROR_INTERNET_INVALID_SERVER_RESPONSE: u32 = 12152;
const ERROR_INTERNET_INVALID_HEADER: u32 = 12153;
const ERROR_INTERNET_SECURITY_CHANNEL_ERROR: u32 = 12157;
const ERROR_INTERNET_NOT_SUPPORTED: u32 = 12044;
const ERROR_INTERNET_HTTP_TO_HTTPS_ON_REDIR: u32 = 12046;

const INTERNET_FLAG_NO_AUTO_REDIRECT: u32 = 0x0020_0000;
const INTERNET_OPTION_HTTP_DECODING: u32 = 65;
const INTERNET_OPTION_CONTEXT_VALUE: u32 = 45;
const INTERNET_OPTION_READ_TIMEOUT: u32 = 41;
const INTERNET_OPTION_CONNECT_TIMEOUT: u32 = 40;
const HTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const HTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
const HTTP_ADDREQ_FLAG_COALESCE: u32 = 0x4000_0000;
const HTTP_ADDREQ_FLAG_COALESCE_WITH_SEMICOLON: u32 = 0x0100_0000;
const HTTP_QUERY_CONTENT_TYPE: u32 = 1;
const HTTP_QUERY_CONTENT_LENGTH: u32 = 5;
const HTTP_QUERY_STATUS_CODE: u32 = 19;
const HTTP_QUERY_STATUS_TEXT: u32 = 20;
const HTTP_QUERY_RAW_HEADERS: u32 = 21;
const HTTP_QUERY_RAW_HEADERS_CRLF: u32 = 22;
const HTTP_QUERY_LOCATION: u32 = 33;
const HTTP_QUERY_SET_COOKIE: u32 = 43;
const HTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const HTTP_QUERY_FLAG_COALESCE: u32 = 0x1000_0000;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_URL_UNITS: usize = 32_768;
const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Session,
    Connect,
    Request,
}

struct Response {
    status: u32,
    reason: String,
    headers: Vec<(String, String)>,
    raw_head: Vec<u8>,
    body: Vec<u8>,
    url: Url,
}

struct Handle {
    kind: Kind,
    url: Option<Url>,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    response: Option<Response>,
    position: usize,
    context: u64,
    flags: u32,
    decoding: bool,
}

impl Handle {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            url: None,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            response: None,
            position: 0,
            context: 0,
            flags: 0,
            decoding: true,
        }
    }
}

#[derive(Default)]
pub(crate) struct WinInet {
    next: u64,
    handles: BTreeMap<u64, Handle>,
    cookies: CookieJar,
}

fn internet(state: &ServicesState) -> std::sync::MutexGuard<'_, WinInet> {
    state.wininet.lock().expect("WinINet state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<String, u32> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = memory
            .read_u16(address + 2 * index as u64)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER);
        }
        units.push(unit);
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn read_narrow(memory: &GuestMemory, address: u64, limit: usize) -> Result<String, u32> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut bytes = Vec::new();
    for index in 0..limit {
        let byte = memory
            .read_u8(address + index as u64)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        if byte == 0 {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn read_text(memory: &GuestMemory, address: u64, wide: bool) -> Result<String, u32> {
    if wide {
        read_wide(memory, address, MAX_URL_UNITS)
    } else {
        read_narrow(memory, address, MAX_URL_UNITS)
    }
}

fn write_text(
    memory: &mut GuestMemory,
    address: u64,
    capacity: u32,
    text: &str,
    wide: bool,
    length_out: u64,
) -> Result<u64, u32> {
    let needed = if wide {
        text.encode_utf16().count() + 1
    } else {
        text.len() + 1
    };
    if address == 0 || capacity as usize == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (capacity as usize) < needed {
        if length_out != 0 {
            memory
                .write_u32(length_out, needed as u32)
                .map_err(|_| ERROR_INSUFFICIENT_BUFFER)?;
        }
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    if wide {
        let mut bytes = Vec::with_capacity(needed * 2);
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
    } else {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
    }
    if length_out != 0 {
        memory
            .write_u32(length_out, needed as u32)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
    }
    Ok(1)
}

fn parse_url_guest(memory: &GuestMemory, address: u64, wide: bool) -> Result<Url, u32> {
    let text = read_text(memory, address, wide)?;
    parse(&text).map_err(|error| match error {
        xenora_win_inet_shell::url::UrlError::UnsupportedScheme => {
            ERROR_INTERNET_UNRECOGNIZED_SCHEME
        }
        _ => ERROR_INTERNET_INVALID_URL,
    })
}

fn allocate_handle(state: &ServicesState, kind: Kind) -> Result<u64, u32> {
    let mut net = internet(state);
    if net.handles.len() >= 256 {
        return Err(ERROR_INTERNET_OUT_OF_HANDLES);
    }
    let id = net
        .next
        .checked_add(1)
        .ok_or(ERROR_INTERNET_OUT_OF_HANDLES)?;
    net.next = id;
    let handle = 0x4900_0000_0000 + id * 4;
    net.handles.insert(handle, Handle::new(kind));
    Ok(handle)
}

fn handle_kind(state: &ServicesState, handle: u64) -> Option<Kind> {
    internet(state).handles.get(&handle).map(|entry| entry.kind)
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn valid_header_value(value: &str) -> bool {
    !value
        .bytes()
        .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
}

/// Split an `InternetAddRequestHeaders` block into header lines. Each line is
/// `name: value`, separated by CRLF, LF or a NUL terminator.
fn parse_header_block(text: &str) -> Result<Vec<(String, String)>, u32> {
    let mut headers = Vec::new();
    for line in text.split(['\r', '\n', '\0']) {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(ERROR_INTERNET_INVALID_HEADER);
        };
        let name = name.trim();
        let value = value.trim();
        if !valid_header_name(name) || !valid_header_value(value) {
            return Err(ERROR_INTERNET_INVALID_HEADER);
        }
        headers.push((name.to_string(), value.to_string()));
    }
    Ok(headers)
}

/// Fetch a loopback HTTP resource for another guest service. The cookie jar
/// and redirect policy match `InternetOpenUrl`.
pub(super) fn download_guest(state: &ServicesState, url: &Url) -> Result<Vec<u8>, u32> {
    exchange(state, url, "GET", &[], None, true, true).map(|response| response.body)
}

fn exchange(
    state: &ServicesState,
    url: &Url,
    method: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    follow: bool,
    send_cookies: bool,
) -> Result<Response, u32> {
    let mut current = url.clone();
    let mut method = method.to_string();
    let mut body = body.map(<[u8]>::to_vec);
    let mut extra = headers.to_vec();
    for _ in 0..=MAX_REDIRECTS {
        if current.scheme.eq_ignore_ascii_case("https") {
            return Err(ERROR_INTERNET_SECURITY_CHANNEL_ERROR);
        }
        if !current.scheme.eq_ignore_ascii_case("http") {
            return Err(ERROR_INTERNET_UNRECOGNIZED_SCHEME);
        }
        let host = current.host.clone().ok_or(ERROR_INTERNET_INVALID_URL)?;
        if !is_loopback_host(&host) {
            return Err(ERROR_INTERNET_CANNOT_CONNECT);
        }
        let port = current.port.unwrap_or(80);
        let address = if host.contains(':') {
            SocketAddr::new(
                host.parse().map_err(|_| ERROR_INTERNET_NAME_NOT_RESOLVED)?,
                port,
            )
        } else if let Ok(ip) = host.parse::<IpAddr>() {
            SocketAddr::new(ip, port)
        } else {
            (host.as_str(), port)
                .to_socket_addrs()
                .map_err(|_| ERROR_INTERNET_NAME_NOT_RESOLVED)?
                .next()
                .ok_or(ERROR_INTERNET_NAME_NOT_RESOLVED)?
        };
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))
            .map_err(|_| ERROR_INTERNET_CANNOT_CONNECT)?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut path = current.path.clone();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(query) = &current.query {
            path.push('?');
            path.push_str(query);
        }
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}");
        if current.port.is_some_and(|port| port != 80) {
            request.push_str(&format!(":{}", current.port.expect("checked")));
        }
        request.push_str("\r\nConnection: close\r\n");
        let mut has_agent = false;
        for (name, value) in &extra {
            if name.eq_ignore_ascii_case("host") {
                continue;
            }
            if name.eq_ignore_ascii_case("user-agent") {
                has_agent = true;
            }
            request.push_str(name);
            request.push_str(": ");
            request.push_str(value);
            request.push_str("\r\n");
        }
        if !has_agent {
            request.push_str("User-Agent: Xenora/0.1\r\n");
        }
        if send_cookies {
            let cookies = internet(state)
                .cookies
                .cookie_header(&current, unix_now(state));
            if !cookies.is_empty() {
                request.push_str("Cookie: ");
                request.push_str(&cookies);
                request.push_str("\r\n");
            }
        }
        if let Some(body) = &body {
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|_| ERROR_INTERNET_CONNECTION_ERROR)?;
        if let Some(body) = &body {
            stream
                .write_all(body)
                .map_err(|_| ERROR_INTERNET_CONNECTION_ERROR)?;
        }
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    if raw.len() + read > MAX_BODY_BYTES + MAX_HEADER_BYTES {
                        return Err(ERROR_INTERNET_CONNECTION_ERROR);
                    }
                    raw.extend_from_slice(&chunk[..read]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return Err(ERROR_INTERNET_TIMEOUT);
                }
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(ERROR_INTERNET_TIMEOUT);
                }
                Err(_) => return Err(ERROR_INTERNET_CONNECTION_ERROR),
            }
        }
        let head_end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or(ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        let head = &raw[..head_end];
        let body_start = head_end + 4;
        let text = String::from_utf8_lossy(head);
        let mut lines = text.split("\r\n");
        let status_line = lines.next().ok_or(ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or_default();
        if !version.starts_with("HTTP/1.") {
            return Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE);
        }
        let status: u32 = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or(ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        let reason = parts.next().unwrap_or_default().to_string();
        let mut response_headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let Some((name, value)) = line.split_once(':') else {
                return Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE);
            };
            if !valid_header_name(name.trim()) {
                return Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE);
            }
            response_headers.push((name.trim().to_string(), value.trim().to_string()));
        }
        let payload = &raw[body_start..];
        let decoded = decode_body(&response_headers, payload)?;
        {
            let mut net = internet(state);
            if send_cookies {
                for (name, value) in &response_headers {
                    if name.eq_ignore_ascii_case("set-cookie") {
                        let _ = net
                            .cookies
                            .set_from_response(&current, value, unix_now(state));
                    }
                }
            }
        }
        let response = Response {
            status,
            reason,
            headers: response_headers,
            raw_head: raw[..body_start].to_vec(),
            body: decoded,
            url: current.clone(),
        };
        let redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
        if !redirect || !follow {
            return Ok(response);
        }
        let location = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("location"))
            .map(|(_, value)| value.clone())
            .ok_or(ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        let next = combine_url(&current, &location).map_err(|_| ERROR_INTERNET_INVALID_URL)?;
        if next.scheme.eq_ignore_ascii_case("https") {
            return Err(ERROR_INTERNET_HTTP_TO_HTTPS_ON_REDIR);
        }
        if status == 303 || (status <= 302 && method != "HEAD") {
            method = "GET".into();
            body = None;
            extra.retain(|(name, _)| {
                !name.eq_ignore_ascii_case("content-type")
                    && !name.eq_ignore_ascii_case("content-length")
            });
        }
        current = next;
    }
    Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE)
}

fn unix_now(state: &ServicesState) -> i64 {
    // The mock clock starts at 1970 and advances in 100 ns units.
    (state.clock.performance_count() / 10_000_000) as i64
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn decode_body(headers: &[(String, String)], payload: &[u8]) -> Result<Vec<u8>, u32> {
    let chunked = headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
    });
    if chunked {
        return decode_chunked(payload);
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok());
    if let Some(length) = length {
        if payload.len() < length || length > MAX_BODY_BYTES {
            return Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE);
        }
        return Ok(payload[..length].to_vec());
    }
    if payload.len() > MAX_BODY_BYTES {
        return Err(ERROR_INTERNET_CONNECTION_ERROR);
    }
    Ok(payload.to_vec())
}

fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, u32> {
    let mut output = Vec::new();
    loop {
        let end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or(ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        let line = String::from_utf8_lossy(&input[..end]);
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| ERROR_INTERNET_INVALID_SERVER_RESPONSE)?;
        input = &input[end + 2..];
        if size == 0 {
            return Ok(output);
        }
        if input.len() < size || output.len() + size > MAX_BODY_BYTES {
            return Err(ERROR_INTERNET_INVALID_SERVER_RESPONSE);
        }
        output.extend_from_slice(&input[..size]);
        input = &input[size..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
}

fn query_value(
    memory: &mut GuestMemory,
    info: u32,
    response: Option<&Response>,
    buffer: u64,
    length: u64,
    wide: bool,
) -> Result<u64, u32> {
    let Some(response) = response else {
        return Err(ERROR_INTERNET_INCORRECT_HANDLE_STATE);
    };
    let base = info & !(HTTP_QUERY_FLAG_NUMBER | HTTP_QUERY_FLAG_COALESCE);
    let number = info & HTTP_QUERY_FLAG_NUMBER != 0;
    if number {
        let Some(value) = (match base {
            HTTP_QUERY_STATUS_CODE => Some(response.status),
            HTTP_QUERY_CONTENT_LENGTH => {
                header(response, "content-length").and_then(|value| value.parse().ok())
            }
            _ => None,
        }) else {
            return Err(ERROR_INTERNET_INVALID_OPTION);
        };
        if buffer == 0
            || memory
                .read_u32(length)
                .map_err(|_| ERROR_INVALID_PARAMETER)?
                < 4
        {
            memory
                .write_u32(length, 4)
                .map_err(|_| ERROR_INSUFFICIENT_BUFFER)?;
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        memory
            .write_u32(buffer, value)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        memory
            .write_u32(length, 4)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        return Ok(1);
    }
    let text = match base {
        HTTP_QUERY_STATUS_TEXT => Some(response.reason.clone()),
        HTTP_QUERY_STATUS_CODE => Some(response.status.to_string()),
        HTTP_QUERY_CONTENT_LENGTH => header(response, "content-length").map(str::to_string),
        HTTP_QUERY_CONTENT_TYPE => header(response, "content-type").map(str::to_string),
        HTTP_QUERY_LOCATION => header(response, "location").map(str::to_string),
        HTTP_QUERY_SET_COOKIE => {
            let values: Vec<&str> = response
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
                .map(|(_, value)| value.as_str())
                .collect();
            (!values.is_empty()).then(|| values.join("\r\n"))
        }
        HTTP_QUERY_RAW_HEADERS | HTTP_QUERY_RAW_HEADERS_CRLF => {
            if wide {
                return Err(ERROR_INTERNET_INVALID_OPTION);
            }
            let mut bytes = response.raw_head.clone();
            if base == HTTP_QUERY_RAW_HEADERS {
                for byte in &mut bytes {
                    if *byte == b'\r' {
                        *byte = 0;
                    }
                }
            }
            bytes.push(0);
            let capacity = memory
                .read_u32(length)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            if buffer == 0 || capacity < bytes.len() as u32 {
                memory
                    .write_u32(length, bytes.len() as u32)
                    .map_err(|_| ERROR_INSUFFICIENT_BUFFER)?;
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            memory
                .write_bytes(buffer, &bytes)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            memory
                .write_u32(length, bytes.len() as u32)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            return Ok(1);
        }
        _ => return Err(ERROR_INTERNET_INVALID_OPTION),
    };
    let text = text.unwrap_or_default();
    let capacity = memory
        .read_u32(length)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    write_text(memory, buffer, capacity, &text, wide, length)
}

/// Implementations behind the generated adapters. Sessions, connections and
/// requests share the one handle table; the adapters only read the documented
/// Win64 arguments.
pub(crate) mod handlers {
    #![allow(clippy::too_many_arguments)]

    use super::*;
    use crate::runtime::ServiceContext;

    /// The documented failure of every entry point this runtime does not model.
    fn wininet_not_supported(context: &mut ServiceContext<'_>) -> Result<u64, ExitReason> {
        context
            .state
            .fail(context.teb, ERROR_INTERNET_NOT_SUPPORTED, 0)
    }

    macro_rules! unsupported {
        ($( $name:ident ( $($param:ident : $ty:ty),* ) ),* $(,)?) => {
            $(
                pub(crate) fn $name(
                    context: &mut ServiceContext<'_>,
                    $($param: $ty),*
                ) -> Result<u64, ExitReason> {
                    let _ = ($($param),*);
                    wininet_not_supported(context)
                }
            )*
        };
    }

    pub(crate) fn internet_open_w(
        context: &mut ServiceContext<'_>,
        _agent: u64,
        _access: u32,
        _proxy: u64,
        _bypass: u64,
        _flags: u32,
    ) -> Result<u64, ExitReason> {
        match allocate_handle(context.state, Kind::Session) {
            Ok(handle) => Ok(handle),
            Err(code) => context.state.fail(context.teb, code, 0),
        }
    }

    pub(crate) fn internet_open_a(
        context: &mut ServiceContext<'_>,
        _agent: u64,
        _access: u32,
        _proxy: u64,
        _bypass: u64,
        _flags: u32,
    ) -> Result<u64, ExitReason> {
        match allocate_handle(context.state, Kind::Session) {
            Ok(handle) => Ok(handle),
            Err(code) => context.state.fail(context.teb, code, 0),
        }
    }

    fn internet_connect(
        context: &mut ServiceContext<'_>,
        session: u64,
        server: u64,
        port: u32,
        _username: u64,
        _password: u64,
        service: u32,
        _flags: u32,
        _context_value: u64,
        wide: bool,
    ) -> Result<u64, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if handle_kind(s, session) != Some(Kind::Session) {
            return s.fail(teb, ERROR_INVALID_HANDLE, 0);
        }
        let host = match read_text(memory, server, wide) {
            Ok(host) if !host.is_empty() => host,
            Ok(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, 0),
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, 0),
        };
        if service != 1 {
            return s.fail(teb, ERROR_INTERNET_NOT_SUPPORTED, 0);
        }
        if !is_loopback_host(&host) {
            return s.fail(teb, ERROR_INTERNET_CANNOT_CONNECT, 0);
        }
        let handle = match allocate_handle(s, Kind::Connect) {
            Ok(handle) => handle,
            Err(code) => return s.fail(teb, code, 0),
        };
        // nServerPort is a WORD in R8; zero means the default port.
        let port = port as u16;
        let port = if port == 0 { 80 } else { port };
        let url = Url {
            scheme: "http".into(),
            host: Some(host),
            port: (port != 80).then_some(port),
            path: "/".into(),
            ..Url::default()
        };
        internet(s)
            .handles
            .get_mut(&handle)
            .expect("new handle")
            .url = Some(url);
        Ok(handle)
    }

    pub(crate) fn internet_connect_w(
        context: &mut ServiceContext<'_>,
        session: u64,
        server: u64,
        port: u32,
        username: u64,
        password: u64,
        service: u32,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        internet_connect(
            context,
            session,
            server,
            port,
            username,
            password,
            service,
            flags,
            context_value,
            true,
        )
    }

    pub(crate) fn internet_connect_a(
        context: &mut ServiceContext<'_>,
        session: u64,
        server: u64,
        port: u32,
        username: u64,
        password: u64,
        service: u32,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        internet_connect(
            context,
            session,
            server,
            port,
            username,
            password,
            service,
            flags,
            context_value,
            false,
        )
    }

    pub(crate) fn internet_close_handle(
        context: &mut ServiceContext<'_>,
        request: u64,
    ) -> Result<bool, ExitReason> {
        Ok(internet(context.state).handles.remove(&request).is_some())
    }

    fn internet_open_url(
        context: &mut ServiceContext<'_>,
        session: u64,
        url: u64,
        headers: u64,
        headers_length: u32,
        flags: u32,
        _context_value: u64,
        wide: bool,
    ) -> Result<u64, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if handle_kind(s, session) != Some(Kind::Session) {
            return s.fail(teb, ERROR_INVALID_HANDLE, 0);
        }
        let url = match parse_url_guest(memory, url, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, 0),
        };
        let headers_text = if headers == 0 || headers_length == 0 {
            String::new()
        } else {
            match read_text(memory, headers, wide) {
                Ok(text) => text,
                Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, 0),
            }
        };
        let headers = match parse_header_block(&headers_text) {
            Ok(headers) => headers,
            Err(code) => return s.fail(teb, code, 0),
        };
        let follow = flags & INTERNET_FLAG_NO_AUTO_REDIRECT == 0;
        let response = match exchange(s, &url, "GET", &headers, None, follow, true) {
            Ok(response) => response,
            Err(code) => return s.fail(teb, code, 0),
        };
        let handle = match allocate_handle(s, Kind::Request) {
            Ok(handle) => handle,
            Err(code) => return s.fail(teb, code, 0),
        };
        if let Some(request) = internet(s).handles.get_mut(&handle) {
            request.url = Some(response.url.clone());
            request.flags = flags;
            request.response = Some(response);
        }
        Ok(handle)
    }

    pub(crate) fn internet_open_url_w(
        context: &mut ServiceContext<'_>,
        session: u64,
        url: u64,
        headers: u64,
        headers_length: u32,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        internet_open_url(
            context,
            session,
            url,
            headers,
            headers_length,
            flags,
            context_value,
            true,
        )
    }

    pub(crate) fn internet_open_url_a(
        context: &mut ServiceContext<'_>,
        session: u64,
        url: u64,
        headers: u64,
        headers_length: u32,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        internet_open_url(
            context,
            session,
            url,
            headers,
            headers_length,
            flags,
            context_value,
            false,
        )
    }

    fn http_open_request(
        context: &mut ServiceContext<'_>,
        connect: u64,
        verb: u64,
        object: u64,
        _version: u64,
        _referrer: u64,
        _accept_types: u64,
        flags: u32,
        _context_value: u64,
        wide: bool,
    ) -> Result<u64, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if handle_kind(s, connect) != Some(Kind::Connect) {
            return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_TYPE, 0);
        }
        let base = internet(s)
            .handles
            .get(&connect)
            .and_then(|entry| entry.url.clone());
        let Some(base) = base else {
            return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_STATE, 0);
        };
        let verb = match read_text(memory, verb, wide) {
            Ok(verb) if !verb.is_empty() => verb,
            _ => "GET".into(),
        };
        let object = match read_text(memory, object, wide) {
            Ok(object) => object,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, 0),
        };
        let url = match combine_url(&base, &object) {
            Ok(url) => url,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, 0),
        };
        let handle = match allocate_handle(s, Kind::Request) {
            Ok(handle) => handle,
            Err(code) => return s.fail(teb, code, 0),
        };
        if let Some(request) = internet(s).handles.get_mut(&handle) {
            request.url = Some(url);
            request.method = verb;
            request.flags = flags;
        }
        Ok(handle)
    }

    pub(crate) fn http_open_request_w(
        context: &mut ServiceContext<'_>,
        connect: u64,
        verb: u64,
        object: u64,
        version: u64,
        referrer: u64,
        accept_types: u64,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        http_open_request(
            context,
            connect,
            verb,
            object,
            version,
            referrer,
            accept_types,
            flags,
            context_value,
            true,
        )
    }

    pub(crate) fn http_open_request_a(
        context: &mut ServiceContext<'_>,
        connect: u64,
        verb: u64,
        object: u64,
        version: u64,
        referrer: u64,
        accept_types: u64,
        flags: u32,
        context_value: u64,
    ) -> Result<u64, ExitReason> {
        http_open_request(
            context,
            connect,
            verb,
            object,
            version,
            referrer,
            accept_types,
            flags,
            context_value,
            false,
        )
    }

    fn http_add_request_headers(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        _length: u32,
        modifiers: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let headers = {
            let text = match read_text(memory, headers, wide) {
                Ok(text) => text,
                Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, false),
            };
            match parse_header_block(&text) {
                Ok(headers) => headers,
                Err(code) => return s.fail(teb, code, false),
            }
        };
        let mut net = internet(s);
        let Some(request) = net.handles.get_mut(&request_handle) else {
            return s.fail(teb, ERROR_INVALID_HANDLE, false);
        };
        if request.kind != Kind::Request {
            return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_TYPE, false);
        }
        for (name, value) in headers {
            let existing = request
                .headers
                .iter()
                .position(|(key, _)| key.eq_ignore_ascii_case(&name));
            if modifiers & HTTP_ADDREQ_FLAG_REPLACE != 0 {
                if let Some(index) = existing {
                    request.headers[index] = (name, value);
                } else {
                    return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, false);
                }
            } else if modifiers & HTTP_ADDREQ_FLAG_COALESCE != 0
                || modifiers & HTTP_ADDREQ_FLAG_COALESCE_WITH_SEMICOLON != 0
            {
                if let Some(index) = existing {
                    let separator = if modifiers & HTTP_ADDREQ_FLAG_COALESCE_WITH_SEMICOLON != 0 {
                        "; "
                    } else {
                        ", "
                    };
                    request.headers[index].1.push_str(separator);
                    request.headers[index].1.push_str(&value);
                } else {
                    request.headers.push((name, value));
                }
            } else {
                if request.headers.len() >= MAX_HEADERS {
                    return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, false);
                }
                match existing {
                    Some(index) if modifiers & HTTP_ADDREQ_FLAG_ADD == 0 => {
                        request.headers[index] = (name, value);
                    }
                    _ => request.headers.push((name, value)),
                }
            }
        }
        if request
            .headers
            .iter()
            .map(|(name, value)| name.len() + value.len() + 4)
            .sum::<usize>()
            > MAX_HEADER_BYTES
        {
            return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, false);
        }
        Ok(true)
    }

    pub(crate) fn http_add_request_headers_w(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        length: u32,
        modifiers: u32,
    ) -> Result<bool, ExitReason> {
        http_add_request_headers(context, request_handle, headers, length, modifiers, true)
    }

    pub(crate) fn http_add_request_headers_a(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        length: u32,
        modifiers: u32,
    ) -> Result<bool, ExitReason> {
        http_add_request_headers(context, request_handle, headers, length, modifiers, false)
    }

    fn http_send_request(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        _headers_length: u32,
        optional: u64,
        optional_length: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if handle_kind(s, request_handle) != Some(Kind::Request) {
            return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_TYPE, false);
        }
        if headers != 0 {
            let text = match read_text(memory, headers, wide) {
                Ok(text) => text,
                Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_HEADER, false),
            };
            let extra = match parse_header_block(&text) {
                Ok(headers) => headers,
                Err(code) => return s.fail(teb, code, false),
            };
            let mut net = internet(s);
            let request = net.handles.get_mut(&request_handle).expect("checked");
            request.headers.extend(extra);
        }
        let body = if optional == 0 {
            Vec::new()
        } else {
            let length = optional_length as usize;
            if length > MAX_BODY_BYTES {
                return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
            }
            let mut bytes = vec![0; length];
            if memory.read_bytes(optional, &mut bytes).is_err() {
                return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
            }
            bytes
        };
        let (url, method, headers, follow) = {
            let net = internet(s);
            let request = net.handles.get(&request_handle).expect("checked");
            let Some(url) = request.url.clone() else {
                return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_STATE, false);
            };
            (
                url,
                request.method.clone(),
                request.headers.clone(),
                request.flags & INTERNET_FLAG_NO_AUTO_REDIRECT == 0,
            )
        };
        let body_option = (!body.is_empty()).then_some(body.as_slice());
        let response = match exchange(s, &url, &method, &headers, body_option, follow, true) {
            Ok(response) => response,
            Err(code) => return s.fail(teb, code, false),
        };
        if let Some(request) = internet(s).handles.get_mut(&request_handle) {
            request.url = Some(response.url.clone());
            request.body = body_option.map(<[u8]>::to_vec);
            request.response = Some(response);
            request.position = 0;
        }
        Ok(true)
    }

    pub(crate) fn http_send_request_w(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        headers_length: u32,
        optional: u64,
        optional_length: u32,
    ) -> Result<bool, ExitReason> {
        http_send_request(
            context,
            request_handle,
            headers,
            headers_length,
            optional,
            optional_length,
            true,
        )
    }

    pub(crate) fn http_send_request_a(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        headers: u64,
        headers_length: u32,
        optional: u64,
        optional_length: u32,
    ) -> Result<bool, ExitReason> {
        http_send_request(
            context,
            request_handle,
            headers,
            headers_length,
            optional,
            optional_length,
            false,
        )
    }

    fn http_query_info(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        info: u32,
        buffer: u64,
        length: u64,
        _index: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let response = {
            let net = internet(s);
            let Some(request) = net.handles.get(&request_handle) else {
                return s.fail(teb, ERROR_INVALID_HANDLE, false);
            };
            if request.kind != Kind::Request {
                return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_TYPE, false);
            }
            request.response.as_ref().map(|response| Response {
                status: response.status,
                reason: response.reason.clone(),
                headers: response.headers.clone(),
                raw_head: response.raw_head.clone(),
                body: Vec::new(),
                url: response.url.clone(),
            })
        };
        if length == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        match query_value(memory, info, response.as_ref(), buffer, length, wide) {
            Ok(value) => Ok(value != 0),
            Err(code) => s.fail(teb, code, false),
        }
    }

    pub(crate) fn http_query_info_w(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        info: u32,
        buffer: u64,
        length: u64,
        index: u32,
    ) -> Result<bool, ExitReason> {
        http_query_info(context, request_handle, info, buffer, length, index, true)
    }

    pub(crate) fn http_query_info_a(
        context: &mut ServiceContext<'_>,
        request_handle: u64,
        info: u32,
        buffer: u64,
        length: u64,
        index: u32,
    ) -> Result<bool, ExitReason> {
        http_query_info(context, request_handle, info, buffer, length, index, false)
    }

    pub(crate) fn internet_read_file(
        context: &mut ServiceContext<'_>,
        file: u64,
        buffer: u64,
        requested: u32,
        read: u64,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let (available, offset) = {
            let net = internet(s);
            let Some(request) = net.handles.get(&file) else {
                return s.fail(teb, ERROR_INVALID_HANDLE, false);
            };
            if request.kind != Kind::Request {
                return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_TYPE, false);
            }
            let Some(response) = &request.response else {
                return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_STATE, false);
            };
            (response.body.len(), request.position)
        };
        let requested = requested as usize;
        if requested > 0 && buffer == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        let count = requested.min(available.saturating_sub(offset));
        if count != 0 {
            let bytes = {
                let net = internet(s);
                let request = net.handles.get(&file).expect("checked");
                let response = request.response.as_ref().expect("checked");
                response.body[offset..offset + count].to_vec()
            };
            if memory.write_bytes(buffer, &bytes).is_err() {
                return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
            }
        }
        if read != 0 {
            memory.write_u32(read, count as u32).map_err(fault)?;
        }
        if let Some(request) = internet(s).handles.get_mut(&file) {
            request.position += count;
        }
        Ok(true)
    }

    pub(crate) fn internet_query_data_available(
        context: &mut ServiceContext<'_>,
        file: u64,
        available: u64,
        _size: u32,
        _reserved: u32,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let (count, offset) = {
            let net = internet(s);
            let Some(request) = net.handles.get(&file) else {
                return s.fail(teb, ERROR_INVALID_HANDLE, false);
            };
            let Some(response) = &request.response else {
                return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_STATE, false);
            };
            (response.body.len(), request.position)
        };
        if available == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        memory
            .write_u32(available, count.saturating_sub(offset) as u32)
            .map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn internet_set_file_pointer(
        context: &mut ServiceContext<'_>,
        file: u64,
        distance: i32,
        method: u32,
        position: u64,
        _context_value: u32,
    ) -> Result<u32, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let distance = i64::from(distance);
        let mut net = internet(s);
        let Some(request) = net.handles.get_mut(&file) else {
            return s.fail(teb, ERROR_INVALID_HANDLE, 0);
        };
        let Some(response) = &request.response else {
            return s.fail(teb, ERROR_INTERNET_INCORRECT_HANDLE_STATE, 0);
        };
        let base = match method {
            0 => 0i64,
            1 => request.position as i64,
            2 => response.body.len() as i64,
            _ => return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, 0),
        };
        let next = base.saturating_add(distance);
        if next < 0 || next > response.body.len() as i64 {
            return s.fail(teb, 87, u32::MAX);
        }
        request.position = next as usize;
        if position != 0 {
            memory.write_u32(position, next as u32).map_err(fault)?;
        }
        Ok(next as u32)
    }

    fn internet_crack_url(
        context: &mut ServiceContext<'_>,
        url: u64,
        record: u64,
        length: u32,
        _flags: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let url = match parse_url_guest(memory, url, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, false),
        };
        if record == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        let mut header = [0u8; 8];
        memory.read_bytes(record, &mut header).map_err(fault)?;
        let size = u32::from_le_bytes(header[..4].try_into().expect("four bytes"));
        if size < 104 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        // ICU_DECODE is applied by the crate when it parses; the length field
        // carries no decoding request of its own.
        let _ = length;
        let parts = [
            (8usize, url.scheme.clone(), 16usize),
            (24, url.host.clone().unwrap_or_default(), 32),
            (40, url.user.clone().unwrap_or_default(), 48),
            (56, url.password.clone().unwrap_or_default(), 64),
            (72, url.path.clone(), 80),
            (88, url.extra_info().unwrap_or_default(), 96),
        ];
        for (pointer_field, value, length_field) in parts {
            let pointer = memory
                .read_u64(record + pointer_field as u64)
                .map_err(fault)?;
            let capacity = memory
                .read_u32(record + length_field as u64)
                .map_err(fault)?;
            if pointer == 0 {
                continue;
            }
            let needed = if wide {
                value.encode_utf16().count() + 1
            } else {
                value.len() + 1
            };
            if capacity as usize >= needed {
                if wide {
                    let mut bytes = Vec::new();
                    for unit in value.encode_utf16() {
                        bytes.extend_from_slice(&unit.to_le_bytes());
                    }
                    bytes.extend_from_slice(&[0, 0]);
                    memory.write_bytes(pointer, &bytes).map_err(fault)?;
                } else {
                    let mut bytes = value.as_bytes().to_vec();
                    bytes.push(0);
                    memory.write_bytes(pointer, &bytes).map_err(fault)?;
                }
            }
            memory
                .write_u32(record + length_field as u64, needed as u32)
                .map_err(fault)?;
        }
        // The scheme kind and default port fields are DWORD and WORD.
        memory
            .write_u32(record + 20, url.scheme_kind() as u32)
            .map_err(fault)?;
        memory
            .write_u16(record + 36, url.effective_port())
            .map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn internet_crack_url_w(
        context: &mut ServiceContext<'_>,
        url: u64,
        record: u64,
        length: u32,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_crack_url(context, url, record, length, flags, true)
    }

    pub(crate) fn internet_crack_url_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        record: u64,
        length: u32,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_crack_url(context, url, record, length, flags, false)
    }

    fn internet_create_url(
        context: &mut ServiceContext<'_>,
        record: u64,
        flags: u32,
        url: u64,
        length: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if record == 0 || length == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        let mut header = [0u8; 8];
        memory.read_bytes(record, &mut header).map_err(fault)?;
        let size = u32::from_le_bytes(header[..4].try_into().expect("four bytes"));
        if size < 104 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        let field = |memory: &GuestMemory, pointer: u64, length: u64| {
            let address = memory.read_u64(record + pointer).unwrap_or(0);
            let capacity = memory.read_u32(record + length).unwrap_or(0);
            if address == 0 {
                return String::new();
            }
            if wide {
                read_wide(memory, address, capacity as usize).unwrap_or_default()
            } else {
                read_narrow(memory, address, capacity as usize).unwrap_or_default()
            }
        };
        let scheme = field(memory, 8, 16);
        let host = field(memory, 24, 32);
        let port = memory.read_u16(record + 36).unwrap_or(0);
        let parts = CreateUrl {
            scheme,
            host: Some(host).filter(|host| !host.is_empty()),
            port: (port != 0).then_some(port),
            path: Some(field(memory, 72, 80)),
            query: {
                let extra = field(memory, 88, 96);
                let extra = extra.strip_prefix('?').unwrap_or(&extra);
                (!extra.is_empty()).then(|| extra.to_string())
            },
            escape: flags & 0x8000_0000 != 0,
            omit_default_port: true,
            ..CreateUrl::default()
        };
        let text = match create_url(&parts) {
            Ok(text) => text,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let capacity = memory.read_u32(length).map_err(fault)?;
        match write_text(memory, url, capacity, &text, wide, length) {
            Ok(value) => Ok(value != 0),
            Err(code) => s.fail(teb, code, false),
        }
    }

    pub(crate) fn internet_create_url_w(
        context: &mut ServiceContext<'_>,
        record: u64,
        flags: u32,
        url: u64,
        length: u64,
    ) -> Result<bool, ExitReason> {
        internet_create_url(context, record, flags, url, length, true)
    }

    pub(crate) fn internet_create_url_a(
        context: &mut ServiceContext<'_>,
        record: u64,
        flags: u32,
        url: u64,
        length: u64,
    ) -> Result<bool, ExitReason> {
        internet_create_url(context, record, flags, url, length, false)
    }

    fn internet_canonicalize_url(
        context: &mut ServiceContext<'_>,
        url: u64,
        output: u64,
        length: u64,
        flags: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let text = match read_text(memory, url, wide) {
            Ok(text) => text,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let canonical = match canonicalize_url(&text, flags & 0x8000_0000 != 0) {
            Ok(text) => text,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let capacity = memory.read_u32(length).map_err(fault)?;
        match write_text(memory, output, capacity, &canonical, wide, length) {
            Ok(value) => Ok(value != 0),
            Err(code) => s.fail(teb, code, false),
        }
    }

    pub(crate) fn internet_canonicalize_url_w(
        context: &mut ServiceContext<'_>,
        url: u64,
        output: u64,
        length: u64,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_canonicalize_url(context, url, output, length, flags, true)
    }

    pub(crate) fn internet_canonicalize_url_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        output: u64,
        length: u64,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_canonicalize_url(context, url, output, length, flags, false)
    }

    fn internet_combine_url(
        context: &mut ServiceContext<'_>,
        base: u64,
        relative: u64,
        output: u64,
        length: u64,
        _flags: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let base = match parse_url_guest(memory, base, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, false),
        };
        let relative = match read_text(memory, relative, wide) {
            Ok(text) => text,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let combined = match combine_url(&base, &relative) {
            Ok(url) => url,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let text = match combined.to_canonical_string() {
            Ok(text) => text,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_URL, false),
        };
        let capacity = memory.read_u32(length).map_err(fault)?;
        match write_text(memory, output, capacity, &text, wide, length) {
            Ok(value) => Ok(value != 0),
            Err(code) => s.fail(teb, code, false),
        }
    }

    pub(crate) fn internet_combine_url_w(
        context: &mut ServiceContext<'_>,
        base: u64,
        relative: u64,
        output: u64,
        length: u64,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_combine_url(context, base, relative, output, length, flags, true)
    }

    pub(crate) fn internet_combine_url_a(
        context: &mut ServiceContext<'_>,
        base: u64,
        relative: u64,
        output: u64,
        length: u64,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        internet_combine_url(context, base, relative, output, length, flags, false)
    }

    fn internet_set_cookie(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let url = match parse_url_guest(memory, url, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, false),
        };
        let name = match read_text(memory, name, wide) {
            Ok(name) => name,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false),
        };
        let data = match read_text(memory, data, wide) {
            Ok(data) => data,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false),
        };
        let header = if name.is_empty() {
            data
        } else {
            format!("{name}={data}")
        };
        let now = unix_now(s);
        if internet(s)
            .cookies
            .set_from_response(&url, &header, now)
            .is_err()
        {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        Ok(true)
    }

    pub(crate) fn internet_set_cookie_w(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
    ) -> Result<bool, ExitReason> {
        internet_set_cookie(context, url, name, data, true)
    }

    pub(crate) fn internet_set_cookie_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
    ) -> Result<bool, ExitReason> {
        internet_set_cookie(context, url, name, data, false)
    }

    fn internet_get_cookie(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let url = match parse_url_guest(memory, url, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, false),
        };
        let name = match read_text(memory, name, wide) {
            Ok(name) => name,
            Err(_) => return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false),
        };
        let now = unix_now(s);
        let text = {
            let jar = &internet(s).cookies;
            if name.is_empty() {
                jar.cookie_header(&url, now)
            } else {
                jar.find(&url, &name, now)
                    .map(|cookie| format!("{}={}", cookie.name, cookie.value))
                    .unwrap_or_default()
            }
        };
        let capacity = memory.read_u32(size).map_err(fault)?;
        match write_text(memory, data, capacity, &text, wide, size) {
            Ok(value) => Ok(value != 0),
            Err(ERROR_INSUFFICIENT_BUFFER) => s.fail(teb, ERROR_INSUFFICIENT_BUFFER, false),
            Err(code) => s.fail(teb, code, false),
        }
    }

    pub(crate) fn internet_get_cookie_w(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        internet_get_cookie(context, url, name, data, size, true)
    }

    pub(crate) fn internet_get_cookie_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        name: u64,
        data: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        internet_get_cookie(context, url, name, data, size, false)
    }

    pub(crate) fn internet_attempt_connect(
        _context: &mut ServiceContext<'_>,
        _reserved: u32,
    ) -> Result<bool, ExitReason> {
        Ok(false)
    }

    pub(crate) fn internet_get_connected_state(
        context: &mut ServiceContext<'_>,
        flags: u64,
        _reserved: u32,
    ) -> Result<bool, ExitReason> {
        // The second argument is reserved and carries no pointer.
        if flags != 0 {
            context.memory.write_u32(flags, 0x42).map_err(fault)?;
        }
        Ok(true)
    }

    fn internet_check_connection(
        context: &mut ServiceContext<'_>,
        url: u64,
        _flags: u32,
        _reserved: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let url = match parse_url_guest(memory, url, wide) {
            Ok(url) => url,
            Err(code) => return s.fail(teb, code, false),
        };
        if url.scheme != "http" || !is_loopback_host(url.host.as_deref().unwrap_or("")) {
            return s.fail(teb, ERROR_INTERNET_CANNOT_CONNECT, false);
        }
        Ok(true)
    }

    pub(crate) fn internet_check_connection_w(
        context: &mut ServiceContext<'_>,
        url: u64,
        flags: u32,
        reserved: u32,
    ) -> Result<bool, ExitReason> {
        internet_check_connection(context, url, flags, reserved, true)
    }

    pub(crate) fn internet_check_connection_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        flags: u32,
        reserved: u32,
    ) -> Result<bool, ExitReason> {
        internet_check_connection(context, url, flags, reserved, false)
    }

    /// Callback dispatch would need the scheduler; Xenora reports the absence
    /// with `INTERNET_INVALID_STATUS_CALLBACK` at registration, as documented.
    fn internet_set_status_callback(
        context: &mut ServiceContext<'_>,
        _session: u64,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        context.state.fail(context.teb, 12006, 0)
    }

    pub(crate) fn internet_set_status_callback_a(
        context: &mut ServiceContext<'_>,
        session: u64,
        callback: u64,
    ) -> Result<u64, ExitReason> {
        internet_set_status_callback(context, session, callback)
    }

    pub(crate) fn internet_set_status_callback_w(
        context: &mut ServiceContext<'_>,
        session: u64,
        callback: u64,
    ) -> Result<u64, ExitReason> {
        internet_set_status_callback(context, session, callback)
    }

    fn internet_query_option(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u64,
        _wide: bool,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        if option != INTERNET_OPTION_CONTEXT_VALUE && option != INTERNET_OPTION_HTTP_DECODING {
            return s.fail(teb, ERROR_INTERNET_INVALID_OPTION, false);
        }
        if length == 0 {
            return s.fail(teb, ERROR_INTERNET_INVALID_PARAMETER, false);
        }
        let values = {
            let net = internet(s);
            let Some(entry) = net.handles.get(&handle) else {
                return s.fail(teb, ERROR_INVALID_HANDLE, false);
            };
            if option == INTERNET_OPTION_CONTEXT_VALUE {
                (entry.context, 8u32)
            } else {
                (u64::from(entry.decoding as u8), 4u32)
            }
        };
        if memory.read_u32(length).unwrap_or(0) < values.1 {
            memory.write_u32(length, values.1).map_err(fault)?;
            return s.fail(teb, ERROR_INSUFFICIENT_BUFFER, false);
        }
        if buffer != 0 {
            if values.1 == 8 {
                memory.write_u64(buffer, values.0).map_err(fault)?;
            } else {
                memory.write_u32(buffer, values.0 as u32).map_err(fault)?;
            }
        }
        memory.write_u32(length, values.1).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn internet_query_option_w(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u64,
    ) -> Result<bool, ExitReason> {
        internet_query_option(context, handle, option, buffer, length, true)
    }

    pub(crate) fn internet_query_option_a(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u64,
    ) -> Result<bool, ExitReason> {
        internet_query_option(context, handle, option, buffer, length, false)
    }

    pub(crate) fn internet_set_option_w(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u32,
    ) -> Result<bool, ExitReason> {
        internet_set_option(context, handle, option, buffer, length)
    }

    pub(crate) fn internet_set_option_a(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u32,
    ) -> Result<bool, ExitReason> {
        internet_set_option(context, handle, option, buffer, length)
    }

    fn internet_set_option(
        context: &mut ServiceContext<'_>,
        handle: u64,
        option: u32,
        buffer: u64,
        length: u32,
    ) -> Result<bool, ExitReason> {
        let s = context.state;
        let teb = context.teb;
        let memory = &mut *context.memory;
        let mut net = internet(s);
        let Some(entry) = net.handles.get_mut(&handle) else {
            return s.fail(teb, ERROR_INVALID_HANDLE, false);
        };
        match option {
            INTERNET_OPTION_CONTEXT_VALUE if length == 8 => {
                entry.context = memory.read_u64(buffer).unwrap_or(0);
                Ok(true)
            }
            INTERNET_OPTION_HTTP_DECODING if length == 4 => {
                entry.decoding = memory.read_u32(buffer).unwrap_or(0) != 0;
                Ok(true)
            }
            INTERNET_OPTION_READ_TIMEOUT | INTERNET_OPTION_CONNECT_TIMEOUT if length == 4 => {
                Ok(true)
            }
            _ => s.fail(teb, ERROR_INTERNET_INVALID_OPTION, false),
        }
    }

    unsupported! {
        http_send_request_ex_w(request: u64, buffers_in: u64, buffers_out: u64, flags: u32, context_value: u64),
        http_send_request_ex_a(request: u64, buffers_in: u64, buffers_out: u64, flags: u32, context_value: u64),
        http_end_request_w(request: u64, buffers_out: u64, flags: u32, context_value: u64),
        http_end_request_a(request: u64, buffers_out: u64, flags: u32, context_value: u64),
        internet_read_file_ex_w(file: u64, buffers_out: u64, flags: u32, context_value: u64),
        internet_read_file_ex_a(file: u64, buffers_out: u64, flags: u32, context_value: u64),
        internet_write_file(file: u64, buffer: u64, to_write: u32, written: u64),
        internet_set_cookie_ex_w(url: u64, name: u64, data: u64, flags: u32, reserved: u64),
        internet_set_cookie_ex_a(url: u64, name: u64, data: u64, flags: u32, reserved: u64),
        internet_get_cookie_ex_w(url: u64, name: u64, data: u64, size: u64, flags: u32, reserved: u64),
        internet_get_cookie_ex_a(url: u64, name: u64, data: u64, size: u64, flags: u32, reserved: u64),
        create_url_cache_entry_w(url: u64, expected_size: u32, extension: u64, file_name: u64, reserved: u32),
        create_url_cache_entry_a(url: u64, expected_size: u32, extension: u64, file_name: u64, reserved: u32),
        commit_url_cache_entry_w(url: u64, local_file: u64, expire: u64, modified: u64, kind: u32, header: u64, header_chars: u32, extension: u64, extension_chars: u32, context: u64, context_chars: u32),
        commit_url_cache_entry_a(url: u64, local_file: u64, expire: u64, modified: u64, kind: u32, header: u64, header_chars: u32, extension: u64, extension_chars: u32, context: u64, context_chars: u32),
        retrieve_url_cache_entry_file_w(url: u64, info: u64, size: u64, reserved: u32),
        retrieve_url_cache_entry_file_a(url: u64, info: u64, size: u64, reserved: u32),
        unlock_url_cache_entry_file_w(url: u64, reserved: u32),
        unlock_url_cache_entry_file_a(url: u64, reserved: u32),
        find_first_url_cache_entry_w(pattern: u64, info: u64, size: u64),
        find_first_url_cache_entry_a(pattern: u64, info: u64, size: u64),
        find_next_url_cache_entry_w(handle: u64, info: u64, size: u64),
        find_next_url_cache_entry_a(handle: u64, info: u64, size: u64),
        find_close_url_cache(handle: u64),
        delete_url_cache_entry_w(url: u64),
        delete_url_cache_entry_a(url: u64),
        get_url_cache_entry_info_w(url: u64, info: u64, size: u64),
        get_url_cache_entry_info_a(url: u64, info: u64, size: u64),
        ftp_open_file_w(connect: u64, file_name: u64, access: u32, flags: u32, context_value: u64),
        ftp_open_file_a(connect: u64, file_name: u64, access: u32, flags: u32, context_value: u64),
        ftp_get_file_w(connect: u64, remote: u64, new_file: u64, fail_if_exists: u32, attributes: u32, flags: u32, context_value: u64),
        ftp_get_file_a(connect: u64, remote: u64, new_file: u64, fail_if_exists: u32, attributes: u32, flags: u32, context_value: u64),
        ftp_put_file_w(connect: u64, local: u64, remote: u64, flags: u32, context_value: u64),
        ftp_put_file_a(connect: u64, local: u64, remote: u64, flags: u32, context_value: u64),
        ftp_find_first_file_w(connect: u64, search: u64, find_data: u64, flags: u32, context_value: u64),
        ftp_find_first_file_a(connect: u64, search: u64, find_data: u64, flags: u32, context_value: u64),
        internet_find_next_file_w(find: u64, find_data: u64),
        internet_find_next_file_a(find: u64, find_data: u64),
        ftp_set_current_directory_w(connect: u64, directory: u64),
        ftp_set_current_directory_a(connect: u64, directory: u64),
        ftp_get_current_directory_w(connect: u64, directory: u64, length: u64),
        ftp_get_current_directory_a(connect: u64, directory: u64, length: u64),
        ftp_create_directory_w(connect: u64, directory: u64),
        ftp_create_directory_a(connect: u64, directory: u64),
        ftp_remove_directory_w(connect: u64, directory: u64),
        ftp_remove_directory_a(connect: u64, directory: u64),
        ftp_delete_file_w(connect: u64, file_name: u64),
        ftp_delete_file_a(connect: u64, file_name: u64),
        ftp_rename_file_w(connect: u64, existing: u64, new_name: u64),
        ftp_rename_file_a(connect: u64, existing: u64, new_name: u64),
        ftp_get_file_size(file: u64, size_high: u64),
        ftp_command_w(connect: u64, expect_response: u32, flags: u32, command: u64, context_value: u64, ftp_command: u64),
        ftp_command_a(connect: u64, expect_response: u32, flags: u32, command: u64, context_value: u64, ftp_command: u64),
    }
}
