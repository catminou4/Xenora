// SPDX-License-Identifier: GPL-3.0-or-later

//! Threadpool I/O completion objects through original byte-built PE32+ guests.

mod support;

use support::*;
use xenora_loader::scheduler::Outcome;

const KERNEL32: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreateNamedPipeW"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "WriteFile"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "CreateThreadpoolIo"),
    (KERNEL32, "StartThreadpoolIo"),
    (KERNEL32, "CancelThreadpoolIo"),
    (KERNEL32, "WaitForThreadpoolIoCallbacks"),
    (KERNEL32, "CloseThreadpoolIo"),
    (KERNEL32, "Sleep"),
    (KERNEL32, "SetFileCompletionNotificationModes"),
    ("ws2_32.dll", "WSAStartup"),
    ("ws2_32.dll", "WSASocketW"),
    ("ws2_32.dll", "bind"),
    ("ws2_32.dll", "listen"),
    ("ws2_32.dll", "connect"),
    ("ws2_32.dll", "accept"),
    ("ws2_32.dll", "send"),
    ("ws2_32.dll", "WSARecv"),
    ("ws2_32.dll", "WSAGetLastError"),
    ("ws2_32.dll", "closesocket"),
    ("ws2_32.dll", "WSACleanup"),
];

const OUT_INSTANCE: u64 = SCRATCH + 0x100;
const OUT_CONTEXT: u64 = SCRATCH + 0x108;
const OUT_OVERLAPPED: u64 = SCRATCH + 0x110;
const OUT_RESULT: u64 = SCRATCH + 0x118;
const OUT_BYTES: u64 = SCRATCH + 0x120;
const OUT_IO: u64 = SCRATCH + 0x128;
const COUNT: u64 = SCRATCH + 0x130;
const BUFFER: u64 = SCRATCH + 0x300;
const CTX: u64 = 0x51E0_10CA_11BA_0001;
const FILE_FLAG_OVERLAPPED: u64 = 0x4000_0000;
const PIPE_ACCESS_DUPLEX: u64 = 3;
const ERROR_IO_PENDING: u64 = 997;
const AF_INET: u64 = 2;
const SOCK_STREAM: u64 = 1;
const IPPROTO_TCP: u64 = 6;
const WSA_FLAG_OVERLAPPED: u64 = 1;
const INVALID_SOCKET: u64 = u64::MAX;
const SOCKET_ERROR: u64 = u32::MAX as u64;
const ADDRESS: u64 = SCRATCH + 0x680;
const WSADATA: u64 = SCRATCH + 0x780;
const WSABUF: u64 = SCRATCH + 0x880;
const FLAGS: u64 = SCRATCH + 0x8a0;
const SOCKET_BYTES: u64 = SCRATCH + 0x8a8;

fn push_u32(asm: &mut Vec<u8>, value: u32) {
    asm.extend_from_slice(&value.to_le_bytes());
}

fn io_callback() -> Vec<u8> {
    // PTP_WIN32_IO_CALLBACK(instance, context, overlapped, result, bytes, io).
    // Store the four register arguments and both Win64 stack arguments in the
    // contiguous output block at OUT_INSTANCE.
    let mut asm = Vec::new();
    asm.extend_from_slice(&[0x41, 0xBA]); // mov r10d, OUT_INSTANCE
    push_u32(&mut asm, OUT_INSTANCE as u32);
    asm.extend_from_slice(&[0x49, 0x89, 0x0A]); // mov [r10], rcx
    asm.extend_from_slice(&[0x49, 0x89, 0x52, 0x08]); // mov [r10+8], rdx
    asm.extend_from_slice(&[0x4D, 0x89, 0x42, 0x10]); // mov [r10+0x10], r8
    asm.extend_from_slice(&[0x4D, 0x89, 0x4A, 0x18]); // mov [r10+0x18], r9
    asm.extend_from_slice(&[0x48, 0x8B, 0x44, 0x24, 0x28]); // mov rax,[rsp+0x28]
    asm.extend_from_slice(&[0x49, 0x89, 0x42, 0x20]); // mov [r10+0x20], rax
    asm.extend_from_slice(&[0x48, 0x8B, 0x44, 0x24, 0x30]); // mov rax,[rsp+0x30]
    asm.extend_from_slice(&[0x49, 0x89, 0x42, 0x28]); // mov [r10+0x28], rax
    asm.extend_from_slice(&[0x41, 0xFF, 0x42, 0x30]); // inc dword [r10+0x30]
    asm.push(0xC3);
    asm
}

fn wide(guest: &mut Guest, address: u64, text: &str) -> u64 {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
    address
}

fn pipe(guest: &mut Guest) -> (u64, u64) {
    let name = wide(guest, SCRATCH + 0x700, r"\\.\pipe\xenora-tpio");
    let server = guest.call(
        "CreateNamedPipeW",
        &[
            name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            0,
            1,
            32,
            32,
            0,
            0,
        ],
    );
    assert_ne!(server, u64::MAX);
    let client = guest.call(
        "CreateFileW",
        &[name, 0xC000_0000, 0, 0, 3, FILE_FLAG_OVERLAPPED, 0],
    );
    assert_ne!(client, u64::MAX);
    (server, client)
}

fn socket_address(guest: &mut Guest, port: u16) -> u64 {
    let mut bytes = [0u8; 16];
    bytes[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
    bytes[2..4].copy_from_slice(&port.to_be_bytes());
    bytes[4..8].copy_from_slice(&[127, 0, 0, 1]);
    guest.memory.write_bytes(ADDRESS, &bytes).unwrap();
    ADDRESS
}

fn overlapped_loopback_pair(guest: &mut Guest, port: u16) -> (u64, u64, u64) {
    assert_eq!(guest.call("WSAStartup", &[0x0202, WSADATA]), 0);
    let address = socket_address(guest, port);
    let listener = guest.call("WSASocketW", &[AF_INET, SOCK_STREAM, IPPROTO_TCP, 0, 0, 0]);
    assert_ne!(listener, INVALID_SOCKET);
    assert_eq!(guest.call("bind", &[listener, address, 16]), 0);
    assert_eq!(guest.call("listen", &[listener, 1]), 0);
    let client = guest.call(
        "WSASocketW",
        &[AF_INET, SOCK_STREAM, IPPROTO_TCP, 0, 0, WSA_FLAG_OVERLAPPED],
    );
    assert_ne!(client, INVALID_SOCKET);
    assert_eq!(guest.call("connect", &[client, address, 16]), 0);
    let server = guest.call("accept", &[listener, 0, 0]);
    assert_ne!(server, INVALID_SOCKET);
    (listener, client, server)
}

fn reset(guest: &mut Guest) {
    guest
        .memory
        .write_bytes(SCRATCH + 0x100, &[0; 0x40])
        .unwrap();
    guest
        .memory
        .write_bytes(SCRATCH + 0x180, &[0; 0x40])
        .unwrap();
}

fn sleep_once(guest: &mut Guest) {
    let report = guest.scheduled("Sleep", &[1], 1, 20_000);
    assert_eq!(report.outcome, Outcome::Halted);
}

fn make_io(guest: &mut Guest, server: u64) -> u64 {
    let io = guest.call("CreateThreadpoolIo", &[server, routine(0), CTX, 0]);
    assert_ne!(io, 0);
    io
}

fn write_pending(guest: &mut Guest, server: u64, overlapped: u64) {
    guest.memory.write_bytes(overlapped, &[0; 32]).unwrap();
    guest.memory.write_bytes(BUFFER, b"tpio!").unwrap();
    assert_eq!(
        guest.call(
            "WriteFile",
            &[server, BUFFER, 5, SCRATCH + 0x180, overlapped]
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
}

#[test]
fn pipe_completion_invokes_the_six_argument_io_callback() {
    let mut guest = Guest::new(IMPORTS, &[io_callback()]);
    reset(&mut guest);
    let (server, client) = pipe(&mut guest);
    let io = make_io(&mut guest, server);
    let overlapped = SCRATCH + 0x200;

    guest.call("StartThreadpoolIo", &[io]);
    write_pending(&mut guest, server, overlapped);
    sleep_once(&mut guest);

    assert_eq!(guest.u32_at(COUNT), 1);
    assert_ne!(guest.u64_at(OUT_INSTANCE), 0);
    assert_eq!(guest.u64_at(OUT_CONTEXT), CTX);
    assert_eq!(guest.u64_at(OUT_OVERLAPPED), overlapped);
    assert_eq!(guest.u64_at(OUT_RESULT), 0);
    assert_eq!(guest.u64_at(OUT_BYTES), 5);
    assert_eq!(guest.u64_at(OUT_IO), io);

    guest.call("CloseThreadpoolIo", &[io]);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn canceling_a_start_notification_suppresses_the_completion_callback() {
    let mut guest = Guest::new(IMPORTS, &[io_callback()]);
    reset(&mut guest);
    let (server, client) = pipe(&mut guest);
    let io = make_io(&mut guest, server);
    let overlapped = SCRATCH + 0x200;

    guest.call("StartThreadpoolIo", &[io]);
    guest.call("CancelThreadpoolIo", &[io]);
    write_pending(&mut guest, server, overlapped);
    sleep_once(&mut guest);
    assert_eq!(guest.u32_at(COUNT), 0);

    guest.call("CloseThreadpoolIo", &[io]);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn pending_socket_receive_invokes_the_threadpool_io_callback() {
    let mut guest = Guest::new(IMPORTS, &[io_callback()]);
    reset(&mut guest);
    let (_listener, client, server) = overlapped_loopback_pair(&mut guest, 8091);
    let io = make_io(&mut guest, client);
    let overlapped = SCRATCH + 0x200;

    guest.memory.write_bytes(overlapped, &[0; 32]).unwrap();
    guest.memory.write_u32(WSABUF, 8).unwrap();
    guest.memory.write_u64(WSABUF + 8, BUFFER).unwrap();
    guest.memory.write_u32(FLAGS, 0).unwrap();
    guest.memory.write_bytes(BUFFER, b"sock").unwrap();

    guest.call("StartThreadpoolIo", &[io]);
    assert_eq!(
        guest.call(
            "WSARecv",
            &[client, WSABUF, 1, SOCKET_BYTES, FLAGS, overlapped, 0],
        ),
        SOCKET_ERROR
    );
    assert_eq!(guest.call("WSAGetLastError", &[]), ERROR_IO_PENDING);

    // Completing the peer send makes the pending receive finish; the
    // cooperative scheduler boundary then injects the TP_IO callback.
    assert_eq!(guest.call("send", &[server, BUFFER, 4, 0]), 4);
    sleep_once(&mut guest);

    assert_eq!(guest.u32_at(COUNT), 1);
    assert_eq!(guest.u64_at(OUT_CONTEXT), CTX);
    assert_eq!(guest.u64_at(OUT_OVERLAPPED), overlapped);
    assert_eq!(guest.u64_at(OUT_RESULT), 0);
    assert_eq!(guest.u64_at(OUT_BYTES), 4);
    assert_eq!(guest.u64_at(OUT_IO), io);

    guest.call("CloseThreadpoolIo", &[io]);
    assert_eq!(guest.call("closesocket", &[server]), 0);
    assert_eq!(guest.call("closesocket", &[client]), 0);
    assert_eq!(guest.call("WSACleanup", &[]), 0);
}

#[test]
fn skip_completion_port_on_success_suppresses_an_immediate_socket_callback() {
    let mut guest = Guest::new(IMPORTS, &[io_callback()]);
    reset(&mut guest);
    let (_listener, client, server) = overlapped_loopback_pair(&mut guest, 8092);
    let io = make_io(&mut guest, client);
    let overlapped = SCRATCH + 0x200;

    assert_eq!(
        guest.call("SetFileCompletionNotificationModes", &[client, 1]),
        1
    );
    guest.memory.write_bytes(overlapped, &[0; 32]).unwrap();
    guest.memory.write_u32(WSABUF, 8).unwrap();
    guest.memory.write_u64(WSABUF + 8, BUFFER).unwrap();
    guest.memory.write_u32(FLAGS, 0).unwrap();
    guest.memory.write_bytes(BUFFER, b"sock").unwrap();
    assert_eq!(guest.call("send", &[server, BUFFER, 4, 0]), 4);

    guest.call("StartThreadpoolIo", &[io]);
    assert_eq!(
        guest.call(
            "WSARecv",
            &[client, WSABUF, 1, SOCKET_BYTES, FLAGS, overlapped, 0],
        ),
        0
    );
    assert_eq!(guest.u32_at(SOCKET_BYTES), 4);
    sleep_once(&mut guest);
    assert_eq!(guest.u32_at(COUNT), 0);

    // Microsoft requires the application to cancel the start notification in
    // this immediate-success skip mode; doing so leaves the object closable.
    guest.call("CancelThreadpoolIo", &[io]);
    guest.call("CloseThreadpoolIo", &[io]);
    assert_eq!(guest.call("closesocket", &[server]), 0);
    assert_eq!(guest.call("closesocket", &[client]), 0);
    assert_eq!(guest.call("WSACleanup", &[]), 0);
}

#[test]
fn invalid_io_objects_are_rejected() {
    let mut guest = Guest::new(IMPORTS, &[io_callback()]);
    assert_eq!(
        guest.call("CreateThreadpoolIo", &[0, routine(0), CTX, 0]),
        0
    );
    assert_eq!(guest.error(), 87);
    assert_eq!(
        guest.call("CreateThreadpoolIo", &[12345, routine(0), CTX, 0]),
        0
    );
    assert_eq!(guest.error(), 87);
    guest.call("StartThreadpoolIo", &[0]);
    assert_eq!(guest.error(), 87);
    guest.call("CloseThreadpoolIo", &[12345]);
    assert_eq!(guest.error(), 87);
}
