// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest import witnesses for the HTTP/1.1 behaviour of the loopback WinHTTP
//! transport, against an independent server written here from RFC 9112 (message
//! framing), RFC 9110 sections 10.1.1 and 11, RFC 6265 (cookies) and RFC 7617
//! (Basic authentication). The gzip and zlib bodies are vectors produced by
//! Python's standard library (`crates/compress/tests/http_vectors.py`).

mod support;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use support::{Guest, SCRATCH};

const IMPORTS: &[(&str, &str)] = &[
    ("winhttp.dll", "WinHttpOpen"),
    ("winhttp.dll", "WinHttpConnect"),
    ("winhttp.dll", "WinHttpOpenRequest"),
    ("winhttp.dll", "WinHttpAddRequestHeaders"),
    ("winhttp.dll", "WinHttpSetOption"),
    ("winhttp.dll", "WinHttpQueryOption"),
    ("winhttp.dll", "WinHttpSetTimeouts"),
    ("winhttp.dll", "WinHttpSendRequest"),
    ("winhttp.dll", "WinHttpWriteData"),
    ("winhttp.dll", "WinHttpReceiveResponse"),
    ("winhttp.dll", "WinHttpQueryHeaders"),
    ("winhttp.dll", "WinHttpReadData"),
    ("winhttp.dll", "WinHttpSetCredentials"),
    ("winhttp.dll", "WinHttpQueryAuthSchemes"),
    ("kernel32.dll", "GetLastError"),
    ("kernel32.dll", "GetTickCount64"),
];

const HOST: u64 = SCRATCH;
const PATH: u64 = SCRATCH + 0x40;
const VERB: u64 = SCRATCH + 0x80;
const HEADERS: u64 = SCRATCH + 0x100;
const USER: u64 = SCRATCH + 0x300;
const PASSWORD: u64 = SCRATCH + 0x340;
const NAME: u64 = SCRATCH + 0x380;
const VALUE: u64 = SCRATCH + 0x400;
const DATA: u64 = SCRATCH + 0x600;
const LENGTH: u64 = SCRATCH + 0x800;
const NUMBERS: u64 = SCRATCH + 0x810;

const TIMEOUT: Duration = Duration::from_secs(5);
const QUERY_STATUS: u64 = 0x2000_0013;
const QUERY_CUSTOM: u64 = 65535;
const QUERY_RAW_HEADERS_CRLF: u64 = 22;
const QUERY_FLAG_TRAILERS: u64 = 0x0200_0000;
const OPTION_DISABLE_FEATURE: u64 = 63;
const OPTION_SECURE_PROTOCOLS: u64 = 84;
const OPTION_DECOMPRESSION: u64 = 118;
const OPTION_ENABLE_HTTP_PROTOCOL: u64 = 133;
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_NOT_SUPPORTED: u64 = 50;
const ERROR_INVALID_OPERATION: u64 = 4317;
const ERROR_TIMEOUT: u64 = 12002;
const ERROR_INCORRECT_HANDLE_TYPE: u64 = 12018;
const ERROR_INCORRECT_HANDLE_STATE: u64 = 12019;
const ERROR_CONNECTION_ERROR: u64 = 12030;
const ERROR_HEADER_NOT_FOUND: u64 = 12150;
const ERROR_INVALID_SERVER_RESPONSE: u64 = 12152;

const GZIP_GREETING: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0xd7,
    0x51, 0xc8, 0x40, 0xa2, 0xb8, 0x00, 0xe7, 0x42, 0x6e, 0x52, 0x14, 0x00, 0x00, 0x00,
];
const ZLIB_GREETING: &[u8] = &[
    0x78, 0xda, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0xd7, 0x51, 0xc8, 0x40, 0xa2, 0xb8, 0x00, 0x4b, 0x07,
    0x06, 0xdf,
];
const GREETING: &[u8] = b"hello, hello, hello\n";

/// One accepted connection.
struct Peer(TcpStream);

struct Head {
    line: String,
    fields: Vec<(String, String)>,
}

impl Head {
    fn all(&self, name: &str) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }
}

impl Peer {
    fn head(&mut self) -> Head {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 8192);
            bytes.push(self.bytes(1)[0]);
        }
        let text = String::from_utf8(bytes).unwrap();
        let mut lines = text.trim_end_matches("\r\n").split("\r\n");
        let line = lines.next().unwrap().to_owned();
        let fields = lines
            .map(|field| {
                let (name, value) = field.split_once(':').unwrap();
                (name.to_ascii_lowercase(), value.trim().to_owned())
            })
            .collect();
        Head { line, fields }
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.0.read_exact(&mut bytes).unwrap();
        bytes
    }

    fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).unwrap();
    }

    fn respond(&mut self, status: &str, fields: &str, body: &[u8]) {
        let mut response = format!(
            "HTTP/1.1 {status}\r\n{fields}Content-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        self.send(&response);
    }

    /// Nothing more arrives for `wait`, or the client closes.
    fn assert_silent(&mut self, wait: Duration) {
        self.0.set_read_timeout(Some(wait)).unwrap();
        let mut byte = [0];
        match self.0.read(&mut byte) {
            Ok(0) => {}
            Ok(_) => panic!("unexpected request bytes"),
            Err(error) => assert!(matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::ConnectionReset
            )),
        }
        self.0.set_read_timeout(Some(TIMEOUT)).unwrap();
    }
}

struct Server(TcpListener);

impl Server {
    fn accept(&self) -> Peer {
        let start = Instant::now();
        loop {
            match self.0.accept() {
                Ok((socket, peer)) => {
                    assert!(peer.ip().is_loopback());
                    socket.set_nonblocking(false).unwrap();
                    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
                    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
                    return Peer(socket);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(start.elapsed() < TIMEOUT, "guest never connected");
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("accept: {error}"),
            }
        }
    }

    fn assert_no_connection(&self) {
        assert!(self.0.accept().is_err(), "an unexpected connection");
    }
}

fn serve(handler: impl FnOnce(Server) + Send + 'static) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    (port, thread::spawn(move || handler(Server(listener))))
}

struct Client {
    guest: Guest,
    session: u64,
    connection: u64,
}

impl Client {
    fn new(port: u16) -> Self {
        let mut guest = Guest::new(IMPORTS, &[]);
        let session = guest.call("WinHttpOpen", &[0, 1, 0, 0, 0]);
        assert_ne!(session, 0);
        let mut client = Self {
            guest,
            session,
            connection: 0,
        };
        client.wide(HOST, "127.0.0.1");
        client.connection = client
            .guest
            .call("WinHttpConnect", &[session, HOST, port.into(), 0]);
        assert_ne!(client.connection, 0);
        client
    }

    fn wide(&mut self, address: u64, text: &str) {
        for (index, unit) in text.encode_utf16().chain([0]).enumerate() {
            self.guest
                .memory
                .write_u16(address + 2 * index as u64, unit)
                .unwrap();
        }
    }

    fn open(&mut self, verb: &str, path: &str) -> u64 {
        self.wide(VERB, verb);
        self.wide(PATH, path);
        let request = self.guest.call(
            "WinHttpOpenRequest",
            &[self.connection, VERB, PATH, 0, 0, 0, 0],
        );
        assert_ne!(request, 0);
        request
    }

    fn set(&mut self, handle: u64, option: u64, value: u32) -> Result<(), u64> {
        self.guest.memory.write_u32(NUMBERS, value).unwrap();
        match self
            .guest
            .call("WinHttpSetOption", &[handle, option, NUMBERS, 4])
        {
            1 => Ok(()),
            _ => Err(self.guest.error()),
        }
    }

    /// `WinHttpSendRequest` with extra header lines and a body of `total`
    /// bytes, the first `body.len()` of which are passed now.
    fn send(&mut self, request: u64, headers: &str, body: &[u8], total: u64) -> Result<(), u64> {
        let pointer = if headers.is_empty() { 0 } else { HEADERS };
        self.wide(HEADERS, headers);
        self.guest.memory.write_bytes(DATA, body).unwrap();
        let length = if pointer == 0 { 0 } else { u32::MAX.into() };
        match self.guest.call(
            "WinHttpSendRequest",
            &[request, pointer, length, DATA, body.len() as u64, total, 0],
        ) {
            1 => Ok(()),
            _ => Err(self.guest.error()),
        }
    }

    fn receive(&mut self, request: u64) -> Result<u32, u64> {
        if self.guest.call("WinHttpReceiveResponse", &[request, 0]) != 1 {
            return Err(self.guest.error());
        }
        self.guest.memory.write_u32(LENGTH, 4).unwrap();
        assert_eq!(
            self.guest.call(
                "WinHttpQueryHeaders",
                &[request, QUERY_STATUS, 0, NUMBERS, LENGTH, 0]
            ),
            1
        );
        Ok(self.guest.u32_at(NUMBERS))
    }

    fn get(&mut self, path: &str) -> (u64, u32) {
        let request = self.open("GET", path);
        self.send(request, "", b"", 0).unwrap();
        let status = self.receive(request).unwrap();
        (request, status)
    }

    fn read_all(&mut self, request: u64) -> Result<Vec<u8>, u64> {
        let mut body = Vec::new();
        loop {
            if self
                .guest
                .call("WinHttpReadData", &[request, DATA, 7, LENGTH])
                != 1
            {
                return Err(self.guest.error());
            }
            let count = self.guest.u32_at(LENGTH) as usize;
            if count == 0 {
                return Ok(body);
            }
            let mut part = vec![0; count];
            self.guest.memory.read_bytes(DATA, &mut part).unwrap();
            body.extend(part);
            assert!(body.len() < 4096);
        }
    }

    fn header(&mut self, request: u64, level: u64, name: &str) -> Result<String, u64> {
        let pointer = if name.is_empty() { 0 } else { NAME };
        self.wide(NAME, name);
        self.guest.memory.write_u32(LENGTH, 0x200).unwrap();
        if self.guest.call(
            "WinHttpQueryHeaders",
            &[request, level, pointer, VALUE, LENGTH, 0],
        ) != 1
        {
            return Err(self.guest.error());
        }
        let units: Vec<u16> = (0..u64::from(self.guest.u32_at(LENGTH) / 2))
            .map(|index| self.guest.u16_at(VALUE + 2 * index))
            .collect();
        Ok(String::from_utf16(&units).unwrap())
    }
}

#[test]
fn connections_are_reused_unless_keep_alive_is_disabled() {
    let (port, server) = serve(|server| {
        let mut first = server.accept();
        let head = first.head();
        assert_eq!(head.line, "GET /one HTTP/1.1");
        assert_eq!(head.all("connection"), ["Keep-Alive"]);
        first.respond("200 OK", "", b"r1");
        assert_eq!(first.head().line, "GET /two HTTP/1.1");
        first.send(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nr2\r\n0\r\n\r\n");
        assert_eq!(first.head().line, "GET /three HTTP/1.1");
        server.assert_no_connection();
        first.respond("204 No Content", "", b"");
        // Opting out takes a new connection and says so.
        let mut second = server.accept();
        assert_eq!(second.head().all("connection"), ["close"]);
        second.respond("200 OK", "", b"r4");
    });
    let mut client = Client::new(port);
    for (path, body) in [("/one", b"r1".as_slice()), ("/two", b"r2")] {
        let (request, status) = client.get(path);
        assert_eq!(status, 200);
        assert_eq!(client.read_all(request).unwrap(), body);
    }
    assert_eq!(client.get("/three").1, 204);
    let request = client.open("GET", "/four");
    client.set(request, OPTION_DISABLE_FEATURE, 8).unwrap();
    client.send(request, "", b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(200));
    assert_eq!(client.read_all(request).unwrap(), b"r4");
    server.join().unwrap();
}

#[test]
fn only_idempotent_requests_are_retried_on_a_dead_connection() {
    let (port, server) = serve(|server| {
        let mut first = server.accept();
        first.head();
        first.respond("200 OK", "", b"");
        // Read the next request on the same connection, then drop it.
        first.head();
        drop(first);
        let mut second = server.accept();
        assert_eq!(second.head().line, "GET /retried HTTP/1.1");
        second.respond("200 OK", "", b"");
        assert_eq!(second.head().line, "POST /once HTTP/1.1");
        drop(second);
        thread::sleep(Duration::from_millis(100));
        server.assert_no_connection();
    });
    let mut client = Client::new(port);
    assert_eq!(client.get("/").1, 200);
    assert_eq!(client.get("/retried").1, 200);
    let request = client.open("POST", "/once");
    client.send(request, "", b"", 0).unwrap();
    assert_eq!(client.receive(request), Err(ERROR_CONNECTION_ERROR));
    server.join().unwrap();
}

#[test]
fn the_body_waits_for_100_continue() {
    const EXPECT: &str = "Expect: 100-continue\r\n";
    let (port, server) = serve(|server| {
        let mut peer = server.accept();
        let head = peer.head();
        assert_eq!(head.all("expect"), ["100-continue"]);
        assert_eq!(head.all("content-length"), ["4"]);
        peer.assert_silent(Duration::from_millis(100));
        peer.send(b"HTTP/1.1 100 Continue\r\n\r\n");
        assert_eq!(peer.bytes(4), b"body");
        peer.respond("200 OK", "", b"");
        // A final status instead of 100 means the body is not wanted.
        peer.head();
        peer.respond("417 Expectation Failed", "", b"");
        peer.assert_silent(Duration::from_millis(100));
    });
    let mut client = Client::new(port);
    let request = client.open("PUT", "/accepted");
    client.send(request, EXPECT, b"body", 4).unwrap();
    assert_eq!(client.receive(request), Ok(200));
    let request = client.open("PUT", "/refused");
    client.send(request, EXPECT, b"", 4).unwrap();
    assert_eq!(
        client
            .guest
            .call("WinHttpWriteData", &[request, DATA, 4, LENGTH]),
        0
    );
    assert_eq!(client.guest.error(), ERROR_INCORRECT_HANDLE_STATE);
    assert_eq!(client.receive(request), Ok(417));
    server.join().unwrap();
}

#[test]
fn decodes_chunked_gzip_and_deflate_and_exposes_trailers() {
    let (port, server) = serve(|server| {
        let mut peer = server.accept();
        assert_eq!(peer.head().all("accept-encoding"), ["gzip, deflate"]);
        peer.send(
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\
              Trailer: X-Checksum\r\n\r\n",
        );
        for part in GZIP_GREETING.chunks(11) {
            peer.send(format!("{:x}\r\n", part.len()).as_bytes());
            peer.send(part);
            peer.send(b"\r\n");
        }
        peer.send(b"0\r\nX-Checksum: ok\r\n\r\n");
        peer.head();
        peer.respond("200 OK", "Content-Encoding: deflate\r\n", ZLIB_GREETING);
        peer.head();
        let mut corrupt = GZIP_GREETING.to_vec();
        corrupt[22] ^= 1; // The CRC-32 of the member.
        peer.respond("200 OK", "Content-Encoding: gzip\r\n", &corrupt);
    });
    let mut client = Client::new(port);
    client.set(client.session, OPTION_DECOMPRESSION, 3).unwrap();
    let (request, status) = client.get("/gzip");
    assert_eq!(status, 200);
    let trailer = QUERY_CUSTOM | QUERY_FLAG_TRAILERS;
    assert_eq!(
        client.header(request, trailer, "X-Checksum"),
        Err(ERROR_INCORRECT_HANDLE_STATE)
    );
    assert_eq!(client.read_all(request).unwrap(), GREETING);
    assert_eq!(client.header(request, trailer, "X-Checksum").unwrap(), "ok");
    assert_eq!(
        client
            .header(request, QUERY_RAW_HEADERS_CRLF | QUERY_FLAG_TRAILERS, "")
            .unwrap(),
        "X-Checksum: ok\r\n"
    );
    assert_eq!(
        client.header(request, trailer, "Content-Encoding"),
        Err(ERROR_HEADER_NOT_FOUND)
    );
    // The headers describe the response as it was sent.
    assert_eq!(
        client
            .header(request, QUERY_CUSTOM, "Content-Encoding")
            .unwrap(),
        "gzip"
    );
    let (request, _) = client.get("/deflate");
    assert_eq!(client.read_all(request).unwrap(), GREETING);
    let (request, _) = client.get("/corrupt");
    assert_eq!(client.read_all(request), Err(ERROR_INVALID_SERVER_RESPONSE));
    server.join().unwrap();
}

#[test]
fn a_challenge_is_answered_with_credentials_and_cookies_persist() {
    const CUSTOM: &str = "X-Custom: once\r\n";
    // "user:pa ss" in base64.
    const BASIC: &str = "Basic dXNlcjpwYSBzcw==";
    let (port, server) = serve(|server| {
        let mut peer = server.accept();
        let head = peer.head();
        assert!(head.all("authorization").is_empty() && head.all("cookie").is_empty());
        peer.respond(
            "401 Unauthorized",
            "WWW-Authenticate: Digest nonce=\"n\", Basic realm=\"r\"\r\n\
             Set-Cookie: session=abc; Path=/\r\n",
            b"denied",
        );
        let head = peer.head();
        assert_eq!(head.all("authorization"), [BASIC]);
        assert_eq!(head.all("cookie"), ["session=abc"]);
        assert_eq!(head.all("x-custom"), ["once"]);
        peer.respond("200 OK", "", b"");
        // Credentials belong to one request; the cookie to the session.
        let head = peer.head();
        assert!(head.all("authorization").is_empty());
        assert_eq!(head.all("cookie"), ["session=abc"]);
        peer.respond("200 OK", "", b"");
        assert!(peer.head().all("cookie").is_empty());
        peer.respond("200 OK", "", b"");
    });
    let mut client = Client::new(port);
    let request = client.open("GET", "/private");
    let query = [request, NUMBERS, NUMBERS + 4, NUMBERS + 8];
    assert_eq!(client.guest.call("WinHttpQueryAuthSchemes", &query), 0);
    assert_eq!(client.guest.error(), ERROR_INCORRECT_HANDLE_STATE);
    client.send(request, CUSTOM, b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(401));
    assert_eq!(client.guest.call("WinHttpQueryAuthSchemes", &query), 1);
    // Basic and Digest are offered, Digest first; the target is the server.
    assert_eq!(
        [0, 4, 8].map(|offset| client.guest.u32_at(NUMBERS + offset)),
        [9, 8, 0]
    );
    client.wide(USER, "user");
    client.wide(PASSWORD, "pa ss");
    for (target, scheme, error) in [
        (1, 1, ERROR_NOT_SUPPORTED),
        (0, 8, ERROR_NOT_SUPPORTED),
        (0, 0x20, ERROR_INVALID_PARAMETER),
        (2, 1, ERROR_INVALID_PARAMETER),
    ] {
        assert_eq!(
            client.guest.call(
                "WinHttpSetCredentials",
                &[request, target, scheme, USER, PASSWORD, 0]
            ),
            0
        );
        assert_eq!(client.guest.error(), error);
    }
    assert_eq!(
        client
            .guest
            .call("WinHttpSetCredentials", &[request, 0, 1, USER, PASSWORD, 0]),
        1
    );
    client.send(request, CUSTOM, b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(200));
    assert_eq!(client.guest.call("WinHttpQueryAuthSchemes", &query), 0);
    assert_eq!(client.guest.error(), ERROR_INVALID_OPERATION);
    assert_eq!(client.get("").1, 200);
    let request = client.open("GET", "/anonymous");
    client.set(request, OPTION_DISABLE_FEATURE, 1).unwrap();
    client.send(request, "", b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(200));
    server.join().unwrap();
}

/// WinHTTP defines no Bearer scheme: the application supplies the header.
#[test]
fn a_bearer_token_stays_with_the_origin_it_was_sent_to() {
    const TOKEN: &str = "Authorization: Bearer token-1\r\n";
    const ADD: u64 = 0x2000_0000;
    let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    other.set_nonblocking(true).unwrap();
    let other_port = other.local_addr().unwrap().port();
    let (port, server) = serve(move |server| {
        let mut peer = server.accept();
        assert_eq!(peer.head().all("authorization"), ["Bearer token-1"]);
        peer.respond("302 Found", "Location: /same\r\n", b"");
        let mut peer = server.accept();
        let head = peer.head();
        assert_eq!(head.line, "GET /same HTTP/1.1");
        assert_eq!(head.all("authorization"), ["Bearer token-1"]);
        let elsewhere = format!("Location: http://127.0.0.1:{other_port}/other\r\n");
        peer.respond("302 Found", &elsewhere, b"");
        let other = Server(other);
        let mut peer = other.accept();
        let head = peer.head();
        assert!(head.all("authorization").is_empty());
        assert_eq!(head.all("x-custom"), ["once"]);
        peer.respond(
            "401 Unauthorized",
            "WWW-Authenticate: Bearer realm=\"r\"\r\n",
            b"",
        );
        // Sending again adds only what this call supplies.
        let head = peer.head();
        assert!(head.all("authorization").is_empty());
        assert_eq!(head.all("x-custom"), ["twice"]);
        peer.respond("200 OK", "", b"");
    });
    let mut client = Client::new(port);
    let request = client.open("GET", "/start");
    // The token is part of the request before it is sent.
    client.wide(HEADERS, TOKEN);
    assert_eq!(
        client.guest.call(
            "WinHttpAddRequestHeaders",
            &[request, HEADERS, u32::MAX.into(), ADD]
        ),
        1
    );
    client.send(request, "X-Custom: once\r\n", b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(401));
    let query = [request, NUMBERS, NUMBERS + 4, NUMBERS + 8];
    assert_eq!(client.guest.call("WinHttpQueryAuthSchemes", &query), 0);
    assert_eq!(client.guest.error(), ERROR_INVALID_OPERATION);
    client.send(request, "X-Custom: twice\r\n", b"", 0).unwrap();
    assert_eq!(client.receive(request), Ok(200));
    server.join().unwrap();
}

#[test]
fn the_receive_timeout_elapses_on_the_session_clock() {
    let (done, waiting) = mpsc::channel::<()>();
    let (port, server) = serve(move |server| {
        let mut peer = server.accept();
        peer.head();
        let _ = waiting.recv_timeout(TIMEOUT);
    });
    let mut client = Client::new(port);
    let request = client.open("GET", "/silent");
    assert_eq!(
        client
            .guest
            .call("WinHttpSetTimeouts", &[request, 0, 1000, 1000, 300]),
        1
    );
    client.send(request, "", b"", 0).unwrap();
    let before = client.guest.call("GetTickCount64", &[]);
    assert_eq!(client.receive(request), Err(ERROR_TIMEOUT));
    let elapsed = client.guest.call("GetTickCount64", &[]) - before;
    // At least the guest's own timeout, and not the 30 s default.
    assert!((300..30_000).contains(&elapsed), "{elapsed} ms");
    done.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn protocol_options_are_validated() {
    let mut client = Client::new(9);
    let session = client.session;
    let request = client.open("GET", "/");
    for value in [0x2000, 0x2800, 0x2a80, 0x800] {
        client.set(session, OPTION_SECURE_PROTOCOLS, value).unwrap();
        client.guest.memory.write_u32(LENGTH, 4).unwrap();
        assert_eq!(
            client.guest.call(
                "WinHttpQueryOption",
                &[session, OPTION_SECURE_PROTOCOLS, NUMBERS, LENGTH]
            ),
            1
        );
        assert_eq!(client.guest.u32_at(NUMBERS), value);
    }
    for (handle, option, value, error) in [
        (session, OPTION_SECURE_PROTOCOLS, 0x80, ERROR_NOT_SUPPORTED),
        (
            session,
            OPTION_SECURE_PROTOCOLS,
            0x4800,
            ERROR_NOT_SUPPORTED,
        ),
        (
            request,
            OPTION_SECURE_PROTOCOLS,
            0x2000,
            ERROR_INCORRECT_HANDLE_TYPE,
        ),
        (session, OPTION_ENABLE_HTTP_PROTOCOL, 1, ERROR_NOT_SUPPORTED),
        (
            request,
            OPTION_ENABLE_HTTP_PROTOCOL,
            4,
            ERROR_INVALID_PARAMETER,
        ),
        (session, OPTION_DECOMPRESSION, 4, ERROR_INVALID_PARAMETER),
        (request, OPTION_DISABLE_FEATURE, 0, ERROR_INVALID_PARAMETER),
        (request, OPTION_DISABLE_FEATURE, 0x10, ERROR_NOT_SUPPORTED),
    ] {
        assert_eq!(client.set(handle, option, value), Err(error), "{option}");
    }
    client.set(request, OPTION_ENABLE_HTTP_PROTOCOL, 0).unwrap();
    client.set(request, OPTION_DISABLE_FEATURE, 0xf).unwrap();
}
