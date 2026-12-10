// SPDX-License-Identifier: GPL-3.0-or-later

//! Original compiler-linked Win64 callback code, exercised through PE IAT binding
//! in the scheduled ARM64 translator and the x86-64 interpreter. Handle
//! notifications open no network connection; the completion witness talks only
//! to a scripted server on 127.0.0.1.
//!
//! Expectations come from Microsoft Learn:
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nc-winhttp-winhttp_status_callback
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nf-winhttp-winhttpsetstatuscallback
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/ns-winhttp-winhttp_async_result
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nf-winhttp-winhttpreaddata
//! https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nf-winhttp-winhttpclosehandle

#[path = "support/rfc6455.rs"]
mod rfc6455;

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rfc6455::{BASE64, accept_value};
use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const TIMEOUT: Duration = Duration::from_secs(20);
const BODY_LENGTH: usize = 3000;

#[derive(Clone, Copy)]
enum Engine {
    Translator,
    Interpreter,
}

fn build_fixture(name: &str, label: &str) -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{name}-{label}-{}", std::process::id()));
    let build = Command::new("sh")
        .arg(root.join(format!("fixtures/pe/{name}/build.sh")))
        .arg(&out)
        .output()
        .expect("run native fixture builder");
    assert!(
        build.status.success(),
        "{name} fixture build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bytes = fs::read(out.join(format!("{name}.exe"))).unwrap();
    fs::remove_dir_all(out).unwrap();
    bytes
}

/// Runs a guest to completion and returns its exit reason and open handles.
fn run(
    image: &[u8],
    arguments: &[&str],
    engine: Engine,
    budget: usize,
    quantum: usize,
) -> (ExitReason, usize) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    state.set_program_arguments(arguments).unwrap();
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let result = match engine {
        Engine::Translator => run_synthetic_startup_scheduled(
            image,
            layout,
            registry,
            Arc::clone(&state),
            budget,
            quantum,
            |_| {},
        ),
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            image,
            layout,
            registry,
            Arc::clone(&state),
            budget,
            quantum,
            |_| {},
        ),
    }
    .expect("start the authored WinHTTP callback fixture");
    (result.execution.exit_reason, state.open_handle_count())
}

#[test]
fn guest_winhttp_handle_callbacks_preserve_abi_and_lifetimes() {
    let image = build_fixture("winhttp-handle-callbacks", "dbt");
    let (exit, open) = run(
        &image,
        &["winhttp-handle-callbacks.exe"],
        Engine::Translator,
        100_000,
        64,
    );
    assert_eq!(
        exit,
        ExitReason::ProcessExit(0),
        "see the numbered guest checks in callbacks.c"
    );
    assert_eq!(open, 0);
}

fn accept(listener: &TcpListener, expected: &str) -> TcpStream {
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
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    start.elapsed() < TIMEOUT,
                    "guest never requested {expected}"
                );
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("accept: {error}"),
        }
    }
}

/// Accepts the next connection and checks its request line and body.
fn exchange(listener: &TcpListener, line: &str, body: &[u8]) -> (TcpStream, Vec<String>) {
    let mut socket = accept(listener, line);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 4096);
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.trim_end().split("\r\n").map(str::to_owned);
    assert_eq!(lines.next().as_deref(), Some(line));
    let headers: Vec<String> = lines.collect();
    let length = headers
        .iter()
        .filter_map(|header| header.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
    assert_eq!(length, body.len(), "{line}");
    let mut received = vec![0; length];
    socket.read_exact(&mut received).unwrap();
    assert_eq!(received, body, "{line}");
    (socket, headers)
}

fn respond(socket: &mut TcpStream, body: &[u8]) {
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    socket.write_all(&response).unwrap();
}

fn upgrade(listener: &TcpListener, path: &str) -> TcpStream {
    let (mut socket, headers) = exchange(listener, &format!("GET {path} HTTP/1.1"), b"");
    let key = headers
        .iter()
        .filter_map(|header| header.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
        .map(|(_, value)| value.trim())
        .expect("websocket key");
    assert!(key.bytes().take(22).all(|byte| BASE64.contains(&byte)));
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept_value(key)
    );
    socket.write_all(response.as_bytes()).unwrap();
    socket
}

/// Reads one short masked client frame.
fn expect_frame(socket: &mut TcpStream, opcode: u8, expected: &[u8]) {
    let mut header = [0; 2];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header, [0x80 | opcode, 0x80 | expected.len() as u8]);
    let mut mask = [0; 4];
    socket.read_exact(&mut mask).unwrap();
    let mut payload = vec![0; expected.len()];
    socket.read_exact(&mut payload).unwrap();
    for (byte, key) in payload.iter_mut().zip(mask.into_iter().cycle()) {
        *byte ^= key;
    }
    assert_eq!(payload, expected);
}

/// Serves the connections of `fixtures/pe/winhttp-async/async.c`, in order.
fn script(listener: TcpListener) -> JoinHandle<()> {
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        let (mut socket, _) = exchange(&listener, "POST /post HTTP/1.1", b"hello world");
        let body: Vec<u8> = (0..BODY_LENGTH)
            .map(|i| ((i * 7 + 3) % 251) as u8)
            .collect();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {BODY_LENGTH}\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).unwrap();
        socket.write_all(&body[..1000]).unwrap();
        thread::sleep(Duration::from_millis(20));
        socket.write_all(&body[1000..]).unwrap();
        drop(socket);

        // Closed without a response.
        drop(exchange(&listener, "GET /hangup HTTP/1.1", b""));

        let (mut socket, _) = exchange(&listener, "GET /short HTTP/1.1", b"");
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc")
            .unwrap();
        drop(socket);

        let (mut socket, _) = exchange(&listener, "GET /cancel HTTP/1.1", b"");
        respond(&mut socket, b"");

        let (mut socket, _) = exchange(&listener, "GET /masked HTTP/1.1", b"");
        respond(&mut socket, b"masked");

        let (mut socket, _) = exchange(&listener, "POST /sync HTTP/1.1", b"abc");
        respond(&mut socket, b"sync");

        let mut socket = upgrade(&listener, "/echo");
        expect_frame(&mut socket, 1, b"ping");
        socket.write_all(b"\x81\x05pong!").unwrap();
        expect_frame(&mut socket, 8, &1000u16.to_be_bytes());
        socket.write_all(&[0x88, 2, 0x03, 0xe8]).unwrap();
        assert_eq!(
            socket.read(&mut [0]).unwrap(),
            0,
            "nothing follows the close"
        );

        // Dropped without a close frame.
        drop(upgrade(&listener, "/drop"));
    })
}

fn async_witness(label: &str, engine: Engine, quantum: usize) {
    let image = build_fixture("winhttp-async", label);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // A port that was just released has nothing listening on it.
    let refused = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = script(listener);
    let (exit, open) = run(
        &image,
        &["winhttp-async.exe", &port.to_string(), &refused.to_string()],
        engine,
        8_000_000,
        quantum,
    );
    assert_eq!(
        exit,
        ExitReason::ProcessExit(0),
        "the exit code is the line of the failed check in async.c"
    );
    assert_eq!(open, 0);
    server.join().expect("scripted loopback server");
}

#[test]
fn guest_winhttp_async_completions_run_in_the_dbt_quantum_64() {
    async_witness("dbt64", Engine::Translator, 64);
}

#[test]
fn guest_winhttp_async_completions_run_in_the_dbt_quantum_1() {
    async_witness("dbt1", Engine::Translator, 1);
}

#[test]
fn guest_winhttp_async_completions_run_in_the_interpreter() {
    async_witness("interpreter", Engine::Interpreter, 64);
}
