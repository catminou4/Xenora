// SPDX-License-Identifier: GPL-3.0-or-later

//! Original PE32+ witness of TLS 1.2 HTTPS/WSS and Winsock readiness.
//! Only the synthetic session roots and localhost TLS peer are used.
//! The wire-side HTTP and WebSocket expectations are independent of WinHTTP.
//! Sources:
//! https://learn.microsoft.com/en-us/windows/win32/winhttp/option-flags
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/ns-winhttp-winhttp_certificate_info
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nc-winhttp-winhttp_status_callback
//! https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsapoll
//! https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsaeventselect
//! https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsaenumnetworkevents
//! https://learn.microsoft.com/en-us/windows/win32/api/winsock/nf-winsock-ioctlsocket
//! https://www.rfc-editor.org/rfc/rfc5246
//! https://www.rfc-editor.org/rfc/rfc6455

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
use xenora_tls::der::{Reader, unsigned_integer};
use xenora_tls::pk::SigningKey;
use xenora_tls::tls12::{
    ECDHE_ECDSA_AES128_GCM, ECDHE_RSA_AES128_GCM, ServerConfig, TlsConnection,
};
use xenora_tls::x509::Certificate;

const WITNESS: &[u8] = include_bytes!("../../../fixtures/pe/winhttp-https/witness.exe");
const KEY: &[u8; 32] = include_bytes!("../../../fixtures/pki/server-p256.key");
const GOOD: &[u8] = include_bytes!("../../../fixtures/pki/server.der");
const GOOD_RSA: &[u8] = include_bytes!("../../../fixtures/pki/server-rsa.der");
const RSA_KEY: &[u8] = include_bytes!("../../../fixtures/pki/server-rsa.key");
const INTERMEDIATE: &[u8] = include_bytes!("../../../fixtures/pki/intermediate.der");
const WRONG_SAN: &[u8] = include_bytes!("../../../fixtures/pki/wrong-san.der");
const EXPIRED: &[u8] = include_bytes!("../../../fixtures/pki/expired.der");
const UNTRUSTED: &[u8] = include_bytes!("../../../fixtures/pki/untrusted-leaf.der");
const UNTRUSTED_ROOT: &[u8] = include_bytes!("../../../fixtures/pki/untrusted-root.der");
const FILETIME: u64 = 116_444_736_000_000_000 + 1_796_428_800 * 10_000_000;
const TIMEOUT: Duration = Duration::from_secs(10);

fn run(arguments: &[&str], interpreted: bool, quantum: usize) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(FILETIME))));
    state.set_program_arguments(arguments).unwrap();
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
        2_000_000,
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
                assert!(
                    start.elapsed() < TIMEOUT,
                    "guest never contacted TLS listener"
                );
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("accept TLS fixture: {error}"),
        }
    }
}

fn read_record(socket: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0; 5];
    socket.read_exact(&mut header)?;
    let length = usize::from(u16::from_be_bytes([header[3], header[4]]));
    assert!(length <= 18_432, "TLS 1.2 record size");
    let mut record = header.to_vec();
    record.resize(5 + length, 0);
    socket.read_exact(&mut record[5..])?;
    Ok(record)
}

struct Peer {
    socket: TcpStream,
    tls: TlsConnection,
    pending: Vec<u8>,
}

// PKCS#1 test fixture layout and existing DER readers, following
// crates/tls/tests/protocol_loopback.rs. No private-key operations here.
fn rsa_key() -> SigningKey {
    let mut reader = Reader::new(RSA_KEY);
    let mut fields = Reader::new(reader.expect(0x30).unwrap().value);
    assert_eq!(fields.expect(2).unwrap().value, [0]);
    let modulus = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    fields.expect(2).unwrap(); // public exponent
    let private_exponent = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    SigningKey::Rsa {
        modulus,
        private_exponent,
    }
}

fn random_bytes(bytes: &mut [u8; 32]) {
    // SAFETY: getentropy receives a live writable 32-byte array.
    assert_eq!(
        unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) },
        0
    );
}

fn handshake(mut socket: TcpStream, leaf: &[u8], issuer: &[u8], reject: bool) -> Option<Peer> {
    // Fresh independent random inputs, even though all certificates and keys
    // are the original public test vectors.
    let mut random = [0; 32];
    random_bytes(&mut random);
    let mut ephemeral = [0; 32];
    loop {
        random_bytes(&mut ephemeral);
        if xenora_tls::pk::p256_public(&ephemeral).is_ok() {
            break;
        }
    }
    let is_rsa = leaf == GOOD_RSA;
    let signing_key = if is_rsa {
        rsa_key()
    } else {
        SigningKey::P256(*KEY)
    };
    let mut tls = TlsConnection::server(ServerConfig {
        certificates: vec![
            Certificate::parse(leaf).unwrap(),
            Certificate::parse(issuer).unwrap(),
        ],
        signing_key,
        random,
        ephemeral,
    })
    .unwrap();
    while !tls.is_complete() {
        let record = match read_record(&mut socket) {
            Ok(record) => record,
            Err(error)
                if reject
                    && matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
            {
                return None;
            }
            Err(error) => panic!("read handshake record: {error}"),
        };
        if reject && record[0] == 21 {
            return None;
        }
        assert_ne!(record[0], 23, "application data before TLS Finished");
        let result = tls.handshake(&record).unwrap();
        assert_eq!(result.consumed, record.len());
        if !result.output.is_empty() {
            socket.write_all(&result.output).unwrap();
        }
    }
    assert!(!reject, "bad certificate was accepted by the guest");
    assert_eq!(
        tls.cipher_suite(),
        Some(if is_rsa {
            ECDHE_RSA_AES128_GCM
        } else {
            ECDHE_ECDSA_AES128_GCM
        })
    );
    Some(Peer {
        socket,
        tls,
        pending: Vec::new(),
    })
}

impl Peer {
    fn read_exact(&mut self, count: usize) -> Vec<u8> {
        while self.pending.len() < count {
            let record = read_record(&mut self.socket).unwrap();
            let payload = self.tls.decrypt(&record).unwrap();
            assert_eq!(payload.consumed, record.len());
            assert!(!payload.closed);
            self.pending.extend(payload.plaintext);
        }
        self.pending.drain(..count).collect()
    }

    fn send(&mut self, data: &[u8]) {
        let ciphertext = self.tls.encrypt(data).unwrap();
        self.socket.write_all(&ciphertext).unwrap();
    }

    fn request(&mut self, expected: &str, body: &[u8]) -> Vec<(String, String)> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(head.len() < 8192);
            head.extend(self.read_exact(1));
        }
        let head = String::from_utf8(head).unwrap();
        let mut lines = head.trim_end().split("\r\n");
        assert_eq!(lines.next(), Some(expected));
        let headers: Vec<_> = lines
            .map(|line| {
                let (name, value) = line.split_once(':').unwrap();
                (name.to_ascii_lowercase(), value.trim().to_owned())
            })
            .collect();
        let length = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .map_or(0, |(_, value)| value.parse::<usize>().unwrap());
        assert_eq!(length, body.len());
        assert_eq!(self.read_exact(length), body);
        headers
    }

    fn assert_frame(&mut self, kind: u8, payload: &[u8]) {
        let head = self.read_exact(2);
        assert_eq!(head, [kind, 0x80 | payload.len() as u8]);
        let mask = self.read_exact(4);
        let mut wire = self.read_exact(payload.len());
        for (index, byte) in wire.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        assert_eq!(wire, payload);
    }

    fn expect_close_notify(&mut self) {
        assert!(self.pending.is_empty());
        let record = read_record(&mut self.socket).expect("authenticated client close_notify");
        assert_eq!(record[0], 21);
        let payload = self.tls.decrypt(&record).unwrap();
        assert_eq!(payload.consumed, record.len());
        assert!(payload.closed && payload.plaintext.is_empty());
    }

    fn close(mut self) {
        let record = self.tls.close().unwrap();
        // A peer that has finished consuming a length-delimited HTTP response
        // can close its transport before seeing close_notify.
        match self.socket.write_all(&record) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                ) => {}
            Err(error) => panic!("send close_notify: {error}"),
        }
    }
}

fn good_peer(listener: &TcpListener, rsa: bool) -> Peer {
    handshake(
        accept(listener),
        if rsa { GOOD_RSA } else { GOOD },
        INTERMEDIATE,
        false,
    )
    .unwrap()
}

fn valid_exchanges(listener: TcpListener, downgrade_port: u16, wrong_port: u16) {
    for is_async in [false, true] {
        let mut peer = good_peer(&listener, is_async);
        let (line, body) = if is_async {
            ("POST /body HTTP/1.1", &b"hello world"[..])
        } else {
            ("GET /body HTTP/1.1", &b""[..])
        };
        let headers = peer.request(line, body);
        assert!(headers.contains(&("x-witness".to_owned(), "TLS".to_owned())));
        peer.send(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello");
        peer.send(b" world");
        peer.expect_close_notify();
        peer.close();

        let mut peer = good_peer(&listener, is_async);
        let headers = peer.request("GET /socket HTTP/1.1", &[]);
        let (_, key) = headers
            .iter()
            .find(|(name, _)| name == "sec-websocket-key")
            .unwrap();
        let accept = rfc6455::accept_value(key);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        peer.send(response.as_bytes());
        peer.assert_frame(0x81, b"ping");
        peer.send(b"\x81\x04pong");
        peer.assert_frame(0x88, &[0x03, 0xe8]);
        peer.send(b"\x88\x02\x03\xe8");
        peer.expect_close_notify();
        peer.close();
    }
    let good_port = listener.local_addr().unwrap().port();
    let mut peer = good_peer(&listener, false);
    peer.request("GET /redirect-valid HTTP/1.1", &[]);
    peer.send(format!("HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{good_port}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    peer.close();
    let mut peer = good_peer(&listener, true);
    peer.request("GET /final HTTP/1.1", &[]);
    peer.send(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    peer.close();
    let mut peer = good_peer(&listener, false);
    peer.request("GET /redirect-invalid HTTP/1.1", &[]);
    peer.send(format!("HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{wrong_port}/reject\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    peer.close();
    let mut peer = good_peer(&listener, false);
    peer.request("GET /downgrade HTTP/1.1", &[]);
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{downgrade_port}/clear\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    peer.send(response.as_bytes());
    peer.close();
}

#[test]
fn winhttp_https_and_wss_on_guest_engines() {
    let probe = probe_pe_bytes(WITNESS, &ProbeConfig::default()).unwrap();
    assert_eq!(probe.import_error, None);
    for symbol in [
        "WinHttpSendRequest",
        "WinHttpWebSocketCompleteUpgrade",
        "WinHttpQueryOption",
        "CertAddEncodedCertificateToStore",
    ] {
        assert!(
            probe.imports.iter().any(|import| import.symbol == symbol),
            "missing {symbol}"
        );
    }
    for (interpreted, quantum) in [(false, 1), (false, 64), (true, 64)] {
        let good = listener();
        let untrusted = listener();
        let expired = listener();
        let wrong = listener();
        let cleartext = listener();
        let ports: Vec<_> = [&good, &untrusted, &expired, &wrong]
            .iter()
            .map(|listener| listener.local_addr().unwrap().port().to_string())
            .collect();
        let downgrade = cleartext.local_addr().unwrap().port();
        let wrong_port = wrong.local_addr().unwrap().port();
        let valid = thread::spawn(move || valid_exchanges(good, downgrade, wrong_port));
        let failures = [
            (untrusted, UNTRUSTED, UNTRUSTED_ROOT, 2),
            (expired, EXPIRED, INTERMEDIATE, 2),
            (wrong, WRONG_SAN, INTERMEDIATE, 3),
        ]
        .map(|(listener, leaf, issuer, count)| {
            thread::spawn(move || {
                for _ in 0..count {
                    assert!(handshake(accept(&listener), leaf, issuer, true).is_none());
                }
            })
        });
        let mut arguments = vec!["witness.exe", "2"];
        arguments.extend(ports.iter().map(String::as_str));
        run(&arguments, interpreted, quantum);
        valid.join().unwrap();
        for failure in failures {
            failure.join().unwrap();
        }
        assert!(
            matches!(cleartext.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
    }
}

#[test]
fn winsock_readiness_on_guest_engines() {
    let probe = probe_pe_bytes(WITNESS, &ProbeConfig::default()).unwrap();
    assert_eq!(probe.import_error, None);
    for symbol in [
        "WSAPoll",
        "WSAEventSelect",
        "WSAEnumNetworkEvents",
        "WSAWaitForMultipleEvents",
        "ioctlsocket",
        "WaitForMultipleObjects",
    ] {
        assert!(
            probe.imports.iter().any(|import| import.symbol == symbol),
            "missing {symbol}"
        );
    }
    for (interpreted, quantum) in [(false, 1), (false, 64), (true, 64)] {
        run(&["witness.exe", "1"], interpreted, quantum);
    }
}
