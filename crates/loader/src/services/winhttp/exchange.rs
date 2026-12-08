// SPDX-License-Identifier: GPL-3.0-or-later

//! One HTTP/1.1 exchange over a loopback connection: the request head, taking
//! a connection from the session pool, `Expect: 100-continue`, reading and
//! decoding the response body, and returning the connection.

use super::session::{Origin, SessionState};
use super::tls::{ConnectError, Stream};
use super::{
    BodyKind, ChunkedPosition, ERROR_OUTOFMEMORY, ERROR_WINHTTP_CONNECTION_ERROR,
    ERROR_WINHTTP_INCORRECT_HANDLE_STATE, ERROR_WINHTTP_INVALID_SERVER_RESPONSE,
    MAX_READ_CHUNK_BYTES, RequestSnapshot, ResponseHead, ServicesState, TimeoutSettings,
    TransportState, auth, body_framing, build_request_wire, connect_tcp, effective_port,
    fill_chunked_queue, io_winhttp_error, parse_one_response_head, request_path, timeout_duration,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

// WINHTTP_DISABLE_* and WINHTTP_DECOMPRESSION_FLAG_* values
// (Microsoft Learn, "Option Flags").
pub(super) const DISABLE_COOKIES: u32 = 1;
pub(super) const DISABLE_REDIRECTS: u32 = 2;
pub(super) const DISABLE_AUTHENTICATION: u32 = 4;
pub(super) const DISABLE_KEEP_ALIVE: u32 = 8;
pub(super) const DISABLE_ALL: u32 =
    DISABLE_COOKIES | DISABLE_REDIRECTS | DISABLE_AUTHENTICATION | DISABLE_KEEP_ALIVE;
pub(super) const DECOMPRESS_GZIP: u32 = 1;
pub(super) const DECOMPRESS_DEFLATE: u32 = 2;

/// Coded and decoded bodies are held in memory.
const MAX_DECODED_BYTES: usize = 16 * 1024 * 1024;
/// The largest body read only to keep a connection usable: the documented
/// default of `WINHTTP_OPTION_MAX_RESPONSE_DRAIN_SIZE`.
const MAX_DRAIN_BYTES: usize = 1024 * 1024;
/// How long a request body waits for "100 Continue" (RFC 9110 section 10.1.1
/// forbids waiting indefinitely).
const CONTINUE_WAIT: Duration = Duration::from_secs(1);

/// A content coding that is removed before the guest reads the body.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Coding {
    Gzip,
    Deflate,
}

fn has_header(headers: &[(String, String)], wanted: &str) -> bool {
    headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(wanted))
}

fn has_token(headers: &[(String, String)], wanted: &str, token: &str) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case(wanted)
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
    })
}

/// The request line and headers: the application's headers and the ones the
/// session adds for decompression, cookies and authentication.
pub(super) fn request_head(
    state: &ServicesState,
    request: &TransportState,
    snapshot: &RequestSnapshot,
) -> Result<Vec<u8>, u32> {
    let mut headers = request.request_headers.clone();
    let upgrade_key = request.upgrade_key.as_deref();
    if request.decompression != 0 && upgrade_key.is_none() {
        // The option overrides an Accept-Encoding of the application.
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("accept-encoding"));
        let mut codings = Vec::new();
        if request.decompression & DECOMPRESS_GZIP != 0 {
            codings.push("gzip");
        }
        if request.decompression & DECOMPRESS_DEFLATE != 0 {
            codings.push("deflate");
        }
        headers.push(("Accept-Encoding".to_owned(), codings.join(", ")));
    }
    if request.disabled & DISABLE_COOKIES == 0 && !has_header(&headers, "cookie") {
        let cookie = request
            .session
            .cookies
            .lock()
            .expect("WinHTTP cookies")
            .header(
                &snapshot.server,
                &request_path(&snapshot.object_name)?,
                snapshot.secure,
                state.clock.now_filetime(),
            );
        if let Some(cookie) = cookie {
            headers.push(("Cookie".to_owned(), cookie));
        }
    }
    if request.disabled & DISABLE_AUTHENTICATION == 0
        && !has_header(&headers, "authorization")
        && let Some((user, password)) = &request.credentials
    {
        headers.push(("Authorization".to_owned(), auth::basic(user, password)));
    }
    build_request_wire(
        snapshot,
        &headers,
        request.total_length,
        upgrade_key,
        request.disabled & DISABLE_KEEP_ALIVE == 0,
    )
}

fn origin(snapshot: &RequestSnapshot) -> Origin {
    Origin::new(
        &snapshot.server,
        effective_port(snapshot.port, snapshot.secure),
        snapshot.secure,
    )
}

fn apply_timeouts(stream: &Stream, timeouts: TimeoutSettings) -> Result<(), u32> {
    stream
        .set_read_timeout(timeout_duration(timeouts.receive))
        .map_err(io_winhttp_error)?;
    stream
        .set_write_timeout(timeout_duration(timeouts.send))
        .map_err(io_winhttp_error)
}

/// A connection for `snapshot`, and whether it already carried a request. An
/// idle connection of the session is used only when `reuse` allows it and the
/// certificate trust that admitted it is unchanged.
pub(super) fn acquire(
    state: &ServicesState,
    session: &SessionState,
    snapshot: &RequestSnapshot,
    reuse: bool,
) -> Result<(BufReader<Stream>, bool), ConnectError> {
    let origin = origin(snapshot);
    if reuse {
        while let Some(reader) = session.take_idle(&origin) {
            if reader.get_ref().trusted(state) {
                apply_timeouts(reader.get_ref(), snapshot.timeouts)?;
                return Ok((reader, true));
            }
        }
    }
    let port = effective_port(snapshot.port, snapshot.secure);
    let socket = connect_tcp(&snapshot.server, port, snapshot.timeouts)?;
    let mut stream = Stream::plain(socket, std::sync::Arc::clone(&state.clock));
    apply_timeouts(&stream, snapshot.timeouts)?;
    if snapshot.secure {
        stream = stream.secure(state, session, origin, &snapshot.server)?;
    }
    Ok((BufReader::new(stream), false))
}

/// Whether the body must wait for the server's permission to be sent.
pub(super) fn expects_continue(request: &TransportState) -> bool {
    (request.total_length != 0 || request.chunked_upload)
        && has_token(&request.request_headers, "expect", "100-continue")
}

/// Send the head and the body bytes available now. With
/// `Expect: 100-continue` the body waits for the interim response; a final
/// response in its place is returned and the body is not sent.
pub(super) fn transmit(
    reader: &mut BufReader<Stream>,
    head: &[u8],
    body: &[u8],
    verb: &str,
    expects_continue: bool,
) -> Result<Option<(ResponseHead, BodyKind)>, u32> {
    reader.get_mut().write_all(head).map_err(io_winhttp_error)?;
    if expects_continue {
        // Bounded: a peer cannot hold the body back with interim responses.
        for _ in 0..8 {
            if reader.buffer().is_empty()
                && !reader
                    .get_mut()
                    .poll(CONTINUE_WAIT)
                    .map_err(io_winhttp_error)?
            {
                break;
            }
            let response = parse_one_response_head(reader, None)?;
            match response.status {
                100 => break,
                102..=199 => {}
                _ => {
                    let framing = body_framing(&response, verb)?;
                    return Ok(Some((response, framing)));
                }
            }
        }
    }
    reader.get_mut().write_all(body).map_err(io_winhttp_error)?;
    Ok(None)
}

/// Whether the server closed a reused connection before answering.
pub(super) fn closed_before_response(reader: &mut BufReader<Stream>) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    match reader.fill_buf() {
        Ok(buffer) => buffer.is_empty(),
        Err(error) => matches!(
            error.kind(),
            BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof
        ),
    }
}

/// Methods that may be sent again without a second effect (RFC 9110 section
/// 9.2.2).
pub(super) fn idempotent(verb: &str) -> bool {
    ["GET", "HEAD", "PUT", "DELETE", "OPTIONS", "TRACE"]
        .iter()
        .any(|method| verb.eq_ignore_ascii_case(method))
}

/// Whether the server allows another request on the connection of this
/// response (RFC 9112 section 9.3).
pub(super) fn keeps_alive(response: &ResponseHead, framing: BodyKind) -> bool {
    let headers = &response.headers;
    // Ambiguous framing must not be followed by another exchange.
    let ambiguous =
        has_header(headers, "transfer-encoding") && has_header(headers, "content-length");
    response.status != 101
        && !ambiguous
        && !matches!(framing, BodyKind::UntilClose { .. })
        && !has_token(headers, "connection", "close")
        && (response.raw.starts_with("HTTP/1.1 ") || has_token(headers, "connection", "keep-alive"))
}

/// The coding of the body that the request asked to have removed.
pub(super) fn content_coding(
    response: &ResponseHead,
    framing: BodyKind,
    decompression: u32,
) -> Option<Coding> {
    if matches!(framing, BodyKind::Empty | BodyKind::Fixed(0)) || response.status == 101 {
        return None;
    }
    let mut codings = response
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-encoding"));
    let (_, coding) = codings.next()?;
    if codings.next().is_some() {
        return None;
    }
    let gzip = coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip");
    if gzip && decompression & DECOMPRESS_GZIP != 0 {
        Some(Coding::Gzip)
    } else if coding.eq_ignore_ascii_case("deflate") && decompression & DECOMPRESS_DEFLATE != 0 {
        Some(Coding::Deflate)
    } else {
        None
    }
}

/// Hand the connection back once nothing more of the response is on it.
pub(super) fn release_if_complete(request: &mut TransportState) {
    let complete = match request.body {
        BodyKind::Empty | BodyKind::Fixed(0) => true,
        BodyKind::Chunked => request.chunked.position == ChunkedPosition::Eof,
        BodyKind::Fixed(_) | BodyKind::UntilClose { .. } | BodyKind::Decoded => false,
    };
    // An upgrade request keeps its connection for CompleteUpgrade to judge.
    if complete
        && request.keep_alive
        && request.upgrade_key.is_none()
        && request.disabled & DISABLE_KEEP_ALIVE == 0
        && let Some(reader) = request.stream.take()
    {
        let origin = Origin::new(
            &request.server,
            effective_port(request.port, request.secure),
            request.secure,
        );
        request.session.put_idle(origin, reader);
    }
}

/// Read up to `wanted` bytes of the body as it is framed on the wire. An empty
/// result means that `wanted` was zero or the body ended.
fn read_framed(request: &mut TransportState, wanted: usize) -> Result<Vec<u8>, u32> {
    let wanted = wanted.min(MAX_READ_CHUNK_BYTES);
    let TransportState {
        stream,
        chunked,
        body,
        ..
    } = request;
    let limit = match *body {
        BodyKind::Empty | BodyKind::UntilClose { eof: true } | BodyKind::Decoded => 0,
        BodyKind::Fixed(remaining) => usize::try_from(remaining).unwrap_or(wanted).min(wanted),
        BodyKind::UntilClose { eof: false } | BodyKind::Chunked => wanted,
    };
    if limit == 0 {
        return Ok(Vec::new());
    }
    let bytes = if matches!(body, BodyKind::Chunked) {
        // A finished body needs no connection to hand out what is queued.
        if chunked.position != ChunkedPosition::Eof {
            let reader = stream
                .as_mut()
                .ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
            fill_chunked_queue(reader, chunked, limit)?;
        }
        let count = limit.min(chunked.queued.len());
        chunked.queued.drain(..count).collect()
    } else {
        let reader = stream
            .as_mut()
            .ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
        let mut bytes = vec![0; limit];
        let count = reader.read(&mut bytes).map_err(io_winhttp_error)?;
        bytes.truncate(count);
        match body {
            BodyKind::Fixed(remaining) => {
                if count == 0 {
                    return Err(ERROR_WINHTTP_CONNECTION_ERROR);
                }
                *remaining -= count as u64;
            }
            BodyKind::UntilClose { eof } => *eof = count == 0,
            _ => {}
        }
        bytes
    };
    release_if_complete(request);
    Ok(bytes)
}

/// Remove the content coding on first use: the whole coded body is read,
/// checked and decoded before the guest sees any of it.
fn decode_if_needed(request: &mut TransportState) -> Result<(), u32> {
    let Some(coding) = request.coding else {
        return Ok(());
    };
    let mut coded = Vec::new();
    loop {
        let part = read_framed(request, MAX_READ_CHUNK_BYTES)?;
        if part.is_empty() {
            break;
        }
        if coded.len() + part.len() > MAX_DECODED_BYTES {
            return Err(ERROR_OUTOFMEMORY);
        }
        coded.extend(part);
    }
    let decoded = match coding {
        Coding::Gzip => xenora_compress::http::gzip(&coded, MAX_DECODED_BYTES),
        Coding::Deflate => xenora_compress::http::zlib(&coded, MAX_DECODED_BYTES),
    }
    .map_err(|_| ERROR_WINHTTP_INVALID_SERVER_RESPONSE)?;
    request.coding = None;
    request.decoded = decoded.into();
    request.body = BodyKind::Decoded;
    Ok(())
}

/// The number of body bytes that a read can return now; zero is the end.
pub(super) fn available(request: &mut TransportState) -> Result<usize, u32> {
    decode_if_needed(request)?;
    let TransportState {
        stream,
        chunked,
        body,
        decoded,
        ..
    } = request;
    let count = match *body {
        BodyKind::Empty | BodyKind::Fixed(0) | BodyKind::UntilClose { eof: true } => 0,
        BodyKind::Decoded => decoded.len().min(MAX_READ_CHUNK_BYTES),
        BodyKind::Chunked if chunked.position == ChunkedPosition::Eof => chunked.queued.len(),
        BodyKind::Chunked => {
            let reader = stream
                .as_mut()
                .ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
            fill_chunked_queue(reader, chunked, MAX_READ_CHUNK_BYTES)?;
            chunked.queued.len()
        }
        BodyKind::Fixed(remaining) => {
            let reader = stream
                .as_mut()
                .ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
            match reader.fill_buf().map_err(io_winhttp_error)? {
                [] => return Err(ERROR_WINHTTP_CONNECTION_ERROR),
                buffer => usize::try_from(remaining)
                    .unwrap_or(buffer.len())
                    .min(buffer.len()),
            }
        }
        BodyKind::UntilClose { eof: false } => {
            let reader = stream
                .as_mut()
                .ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
            let count = reader.fill_buf().map_err(io_winhttp_error)?.len();
            if count == 0 {
                *body = BodyKind::UntilClose { eof: true };
            }
            count
        }
    };
    release_if_complete(request);
    Ok(count)
}

/// Whether the whole body has arrived, so that its trailers are known.
pub(super) fn body_complete(request: &TransportState) -> bool {
    match request.body {
        BodyKind::Empty
        | BodyKind::Fixed(0)
        | BodyKind::UntilClose { eof: true }
        | BodyKind::Decoded => true,
        BodyKind::Chunked => request.chunked.position == ChunkedPosition::Eof,
        BodyKind::Fixed(_) | BodyKind::UntilClose { eof: false } => false,
    }
}

/// Read up to `wanted` bytes of the body as the guest sees it.
pub(super) fn read(request: &mut TransportState, wanted: usize) -> Result<Vec<u8>, u32> {
    decode_if_needed(request)?;
    if matches!(request.body, BodyKind::Decoded) {
        let count = wanted.min(MAX_READ_CHUNK_BYTES).min(request.decoded.len());
        return Ok(request.decoded.drain(..count).collect());
    }
    read_framed(request, wanted)
}

/// Discard the rest of a response that will not be read, so its connection
/// can be reused. A large or failing body closes the connection instead.
pub(super) fn drain(request: &mut TransportState) {
    request.coding = None;
    let mut total = 0;
    while total <= MAX_DRAIN_BYTES {
        match read_framed(request, MAX_READ_CHUNK_BYTES) {
            Ok(part) if !part.is_empty() => total += part.len(),
            _ => break,
        }
    }
    release_if_complete(request);
    request.stream = None;
}
