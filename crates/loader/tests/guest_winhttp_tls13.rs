// SPDX-License-Identifier: GPL-3.0-or-later

//! Original PE32+ witness of WinHTTP over TLS 1.3 on the x86-64 interpreter and
//! the ARM64 translator. The peer uses `xenora_tls`'s server engine, so this
//! checks the guest services and HTTP/WebSocket framing, not TLS
//! interoperability with another implementation. The HTTP, WebSocket and
//! downgrade expectations are written here from RFC 9112, RFC 6455 and
//! RFC 8446 section 4.1.3, independently of the loader.
//! Source: `fixtures/pe/winhttp-tls13/witness.c`.

#[path = "support/rfc6455.rs"]
mod rfc6455;

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};
use xenora_tls::Error;
use xenora_tls::pk::SigningKey;
use xenora_tls::tls13::{
    Connection, GROUP_X25519, Identity, ServerConfig, Suite, TLS_CHACHA20_POLY1305_SHA256,
};
use xenora_tls::x509::Certificate;

const WITNESS: &[u8] = include_bytes!("../../../fixtures/pe/winhttp-tls13/witness.exe");
const SERVER: &[u8] = include_bytes!("../../../fixtures/pki/ed25519-server.der");
const SEED: &[u8; 32] = include_bytes!("../../../fixtures/pki/ed25519-server.key");
/// 2026-12-05, inside the validity of the test certificates.
const UNIX_TIME: i64 = 1_796_428_800;
const FILETIME: u64 = 116_444_736_000_000_000 + UNIX_TIME as u64 * 10_000_000;
const TIMEOUT: Duration = Duration::from_secs(20);
/// `gzip` of "hello, hello, hello\n", from Python's standard library.
const GZIP_GREETING: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0xd7,
    0x51, 0xc8, 0x40, 0xa2, 0xb8, 0x00, 0xe7, 0x42, 0x6e, 0x52, 0x14, 0x00, 0x00, 0x00,
];

fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    // SAFETY: getentropy receives a live writable 32-byte array.
    assert_eq!(
        unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) },
        0
    );
    bytes
}

fn listener() -> TcpListener {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

fn accept(listener: &TcpListener) -> TcpStream {
    let start = Instant::now();
    loop {
        match listener.accept() {
            Ok((socket, peer)) => {
                assert!(peer.ip().is_loopback());
                socket.set_nonblocking(false).unwrap();
                socket.set_read_timeout(Some(TIMEOUT)).unwrap();
                socket.set_write_timeout(Some(TIMEOUT)).unwrap();
                return socket;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(start.elapsed() < TIMEOUT, "guest never connected");
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("accept: {error}"),
        }
    }
}

fn read_record(socket: &mut TcpStream) -> Vec<u8> {
    let mut record = vec![0; 5];
    socket.read_exact(&mut record).unwrap();
    let length = usize::from(u16::from_be_bytes([record[3], record[4]]));
    assert!(length <= (1 << 14) + 256, "TLS record size");
    record.resize(5 + length, 0);
    socket.read_exact(&mut record[5..]).unwrap();
    record
}

struct Peer {
    socket: TcpStream,
    tls: Connection,
    pending: Vec<u8>,
    key_updates: usize,
}

fn config(ticket_key: [u8; 32]) -> ServerConfig {
    let identity = Identity {
        certificates: vec![Certificate::parse(SERVER).unwrap()],
        key: SigningKey::Ed25519(*SEED),
    };
    let mut p256 = random();
    p256[0] = 0; // Below the group order.
    let mut config = ServerConfig::new(identity, UNIX_TIME, random(), random(), p256);
    config.suites = vec![Suite::Chacha20Poly1305Sha256];
    config.groups = vec![GROUP_X25519];
    config.alpn = vec![b"http/1.1".to_vec()];
    config.ticket_key = Some(ticket_key);
    config
}

fn handshake(listener: &TcpListener, ticket_key: [u8; 32], resumed: bool) -> Peer {
    let mut socket = accept(listener);
    let mut tls = Connection::server(config(ticket_key)).unwrap();
    let mut input = Vec::new();
    while !tls.is_complete() {
        input.extend(read_record(&mut socket));
        let result = match tls.handshake(&input) {
            Err(Error::IncompleteMessage) => continue,
            other => other.unwrap(),
        };
        input.drain(..result.consumed);
        socket.write_all(&result.output).unwrap();
    }
    assert!(input.is_empty());
    assert_eq!(tls.cipher_suite(), Some(TLS_CHACHA20_POLY1305_SHA256));
    assert_eq!(tls.group(), Some(GROUP_X25519));
    assert_eq!(tls.alpn(), Some(b"http/1.1".as_slice()));
    assert_eq!(tls.resumed(), resumed);
    Peer {
        socket,
        tls,
        pending: Vec::new(),
        key_updates: 0,
    }
}

struct Head {
    line: String,
    fields: Vec<(String, String)>,
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}

impl Peer {
    fn bytes(&mut self, count: usize) -> Vec<u8> {
        while self.pending.len() < count {
            let record = read_record(&mut self.socket);
            let decrypted = self.tls.decrypt(&record).unwrap();
            assert!(!decrypted.closed);
            // The only post-handshake message a client sends is KeyUpdate.
            self.key_updates += usize::from(decrypted.post_handshake);
            self.socket.write_all(&decrypted.output).unwrap();
            self.pending.extend(decrypted.plaintext);
        }
        self.pending.drain(..count).collect()
    }

    fn head(&mut self, line: &str) -> Head {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 8192);
            bytes.extend(self.bytes(1));
        }
        let text = String::from_utf8(bytes).unwrap();
        let mut lines = text.trim_end().split("\r\n");
        let head = Head {
            line: lines.next().unwrap().to_owned(),
            fields: lines
                .map(|field| {
                    let (name, value) = field.split_once(':').unwrap();
                    (name.to_ascii_lowercase(), value.trim().to_owned())
                })
                .collect(),
        };
        assert_eq!(head.line, line);
        head
    }

    fn send(&mut self, data: &[u8]) {
        let record = self.tls.encrypt(data).unwrap();
        self.socket.write_all(&record).unwrap();
    }

    /// A masked client frame with a short payload.
    fn frame(&mut self, first: u8, payload: &[u8]) {
        assert_eq!(self.bytes(2), [first, 0x80 | payload.len() as u8]);
        let mask = self.bytes(4);
        let data: Vec<u8> = self
            .bytes(payload.len())
            .iter()
            .zip(mask.iter().cycle())
            .map(|(byte, key)| byte ^ key)
            .collect();
        assert_eq!(data, payload);
    }

    fn expect_close_notify(&mut self) {
        assert!(self.pending.is_empty());
        let record = read_record(&mut self.socket);
        let decrypted = self.tls.decrypt(&record).unwrap();
        assert!(decrypted.closed && decrypted.plaintext.is_empty());
    }
}

/// The three connections one guest session opens.
fn exchanges(listener: &TcpListener, ticket_key: [u8; 32]) {
    let mut first = handshake(listener, ticket_key, false);
    let head = first.head("GET /chunked HTTP/1.1");
    assert_eq!(head.get("accept-encoding"), Some("gzip, deflate"));
    assert_eq!(head.get("connection"), Some("Keep-Alive"));
    assert_eq!(head.get("cookie"), None);
    let mut start = b"HTTP/1.1 200 OK\r\nSet-Cookie: witness=1; Path=/; Secure\r\n\
        Content-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\nb\r\n"
        .to_vec();
    start.extend_from_slice(&GZIP_GREETING[..11]);
    start.extend_from_slice(b"\r\n");
    first.send(&start);
    let update = first.tls.update_keys(true).unwrap();
    first.socket.write_all(&update).unwrap();
    let mut rest = format!("{:x}\r\n", GZIP_GREETING.len() - 11).into_bytes();
    rest.extend_from_slice(&GZIP_GREETING[11..]);
    rest.extend_from_slice(b"\r\n0\r\nX-Checksum: ok\r\n\r\n");
    first.send(&rest);
    assert_eq!(first.key_updates, 0);
    // The same connection, after the client's own KeyUpdate.
    let head = first.head("GET /private HTTP/1.1");
    assert_eq!(first.key_updates, 1);
    assert_eq!(head.get("cookie"), Some("witness=1"));
    assert_eq!(head.get("authorization"), None);
    first.send(
        b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"witness\"\r\n\
          Content-Length: 0\r\n\r\n",
    );
    let head = first.head("GET /private HTTP/1.1");
    assert_eq!(head.get("authorization"), Some("Basic dXNlcjpwYSBzcw=="));
    first.send(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    first.expect_close_notify();

    let mut second = handshake(listener, ticket_key, true);
    let head = second.head("PUT /continue HTTP/1.1");
    assert_eq!(head.get("expect"), Some("100-continue"));
    assert_eq!(head.get("content-length"), Some("4"));
    assert!(second.pending.is_empty());
    second.send(b"HTTP/1.1 100 Continue\r\n\r\n");
    assert_eq!(second.bytes(4), b"body");
    second.send(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone");

    // An upgrade takes its own connection.
    let mut third = handshake(listener, ticket_key, true);
    let head = third.head("GET /socket HTTP/1.1");
    let accept = rfc6455::accept_value(head.get("sec-websocket-key").unwrap());
    third.send(
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .as_bytes(),
    );
    third.frame(0x01, b"fr");
    third.frame(0x00, b"ag");
    third.frame(0x80, b"ment");
    // A fragmented text message with a Ping between its fragments.
    third.send(b"\x01\x02He\x89\x02p?\x00\x02ll\x80\x01o");
    third.frame(0x8a, b"p?");
    third.frame(0x88, b"\x03\xe8bye");
    third.send(b"\x88\x04\x03\xe8ok");
    third.expect_close_notify();
}

/// Answer with a TLS 1.2 ServerHello carrying the downgrade sentinel and
/// expect an illegal_parameter alert.
fn downgrade(listener: &TcpListener) {
    let mut socket = accept(listener);
    let hello = read_record(&mut socket);
    assert_eq!((hello[0], hello[5]), (22, 1));
    let mut body = vec![3, 3];
    body.extend_from_slice(&[0x5a; 24]);
    body.extend_from_slice(b"DOWNGRD\x01");
    body.extend_from_slice(&[0, 0xc0, 0x2b, 0]); // No session id, suite, null compression.
    let mut message = vec![2, 0, 0, body.len() as u8];
    message.extend(body);
    let mut record = vec![22, 3, 3, 0, message.len() as u8];
    record.extend(message);
    socket.write_all(&record).unwrap();
    assert_eq!(read_record(&mut socket), [21, 3, 3, 0, 2, 2, 47]);
}

fn run(interpreted: bool, quantum: usize) {
    let secure = listener();
    let old = listener();
    let port = secure.local_addr().unwrap().port().to_string();
    let old_port = old.local_addr().unwrap().port().to_string();
    let server = thread::spawn(move || {
        // One session for synchronous calls and one for asynchronous calls.
        for _ in 0..2 {
            exchanges(&secure, random());
            downgrade(&old);
        }
    });
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(FILETIME))));
    state
        .set_program_arguments(&["witness.exe", &port, &old_port])
        .unwrap();
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let execute = if interpreted {
        run_synthetic_startup_interpreted_scheduled
    } else {
        run_synthetic_startup_scheduled
    };
    let result = execute(
        WITNESS,
        layout,
        registry,
        Arc::clone(&state),
        5_000_000,
        quantum,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("interpreted={interpreted}, quantum={quantum}: {error:#}"));
    assert_eq!(
        (result.execution.exit_reason, state.exit_status()),
        (ExitReason::ProcessExit(0), Some(0)),
        "interpreted={interpreted}, quantum={quantum}; see guest source line number"
    );
    assert_eq!(result.dbt_metrics.native_bytes_emitted == 0, interpreted);
    assert_eq!(state.open_handle_count(), 0);
    server.join().unwrap();
}

#[test]
fn winhttp_tls13_on_guest_engines() {
    let probe = probe_pe_bytes(WITNESS, &ProbeConfig::default()).unwrap();
    assert_eq!(probe.import_error, None);
    for symbol in [
        "WinHttpSetCredentials",
        "WinHttpQueryAuthSchemes",
        "WinHttpWebSocketQueryCloseStatus",
    ] {
        assert!(
            probe.imports.iter().any(|import| import.symbol == symbol),
            "missing {symbol}"
        );
    }
    for (interpreted, quantum) in [(false, 1), (false, 64), (true, 1), (true, 64)] {
        run(interpreted, quantum);
    }
}
