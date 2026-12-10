// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic guest calls for anonymous pipes. Expectations use Microsoft's
//! public contracts:
//! https://learn.microsoft.com/windows/win32/api/namedpipeapi/nf-namedpipeapi-createpipe
//! https://learn.microsoft.com/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe
//!
//! Direct calls without an attached scheduler report ERROR_NOT_SUPPORTED
//! when a blocking operation would need a peer to run. Scheduled guest calls
//! retry when the peer progresses.

mod support;

use support::{Guest, SCRATCH, import_slot};
use xenora_loader::cpu::Register;
use xenora_loader::memory::MemoryPermissions;

const KERNEL32: &str = "kernel32.dll";
const UCRTBASE: &str = "ucrtbase.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreatePipe"),
    (KERNEL32, "ReadFile"),
    (KERNEL32, "WriteFile"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "DuplicateHandle"),
    (KERNEL32, "PeekNamedPipe"),
    (KERNEL32, "CreateFileA"),
    (UCRTBASE, "_open_osfhandle"),
    (UCRTBASE, "_get_osfhandle"),
    (UCRTBASE, "_read"),
    (UCRTBASE, "_write"),
    (UCRTBASE, "_close"),
    (UCRTBASE, "_dup"),
    (UCRTBASE, "_dup2"),
    (UCRTBASE, "_errno"),
];

const READ_END: u64 = SCRATCH;
const WRITE_END: u64 = SCRATCH + 8;
const BUFFER: u64 = SCRATCH + 0x100;
const COUNT: u64 = SCRATCH + 0x300;
const ERROR_ACCESS_DENIED: u64 = 5;
const ERROR_INVALID_HANDLE: u64 = 6;

fn pipe(guest: &mut Guest) -> (u64, u64) {
    assert_eq!(guest.call("CreatePipe", &[READ_END, WRITE_END, 0, 0]), 1);
    (guest.u64_at(READ_END), guest.u64_at(WRITE_END))
}

fn write(guest: &mut Guest, end: u64, bytes: &[u8]) -> u64 {
    guest.memory.write_bytes(BUFFER, bytes).unwrap();
    guest.call("WriteFile", &[end, BUFFER, bytes.len() as u64, COUNT, 0])
}

fn read(guest: &mut Guest, end: u64, count: u64) -> u64 {
    guest.call("ReadFile", &[end, BUFFER, count, COUNT, 0])
}

#[test]
fn bytes_written_to_a_pipe_read_back_in_order() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    assert_ne!(read_end, 0);
    assert_ne!(write_end, 0);
    assert_ne!(read_end, write_end);
    // Two writes stream their bytes in order; a short read takes the front.
    assert_eq!(write(&mut guest, write_end, b"abc"), 1);
    assert_eq!(write(&mut guest, write_end, b"defg"), 1);
    assert_eq!(read(&mut guest, read_end, 5), 1);
    assert_eq!(guest.u32_at(COUNT), 5);
    let mut bytes = [0; 5];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abcde");
    // The rest is still there for the next read.
    assert_eq!(read(&mut guest, read_end, 8), 1);
    assert_eq!(guest.u32_at(COUNT), 2);
    // Each end refuses the other's direction.
    assert_eq!(write(&mut guest, read_end, b"x"), 0);
    assert_eq!(read(&mut guest, write_end, 1), 0);
    assert_eq!(guest.call("CloseHandle", &[read_end]), 1);
    assert_eq!(guest.call("CloseHandle", &[write_end]), 1);
}

#[test]
fn closing_the_write_end_is_the_end_of_the_stream() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    assert_eq!(write(&mut guest, write_end, b"xy"), 1);
    assert_eq!(guest.call("CloseHandle", &[write_end]), 1);
    // What remains still drains, then the Win32 read reports the broken pipe.
    assert_eq!(read(&mut guest, read_end, 8), 1);
    assert_eq!(guest.u32_at(COUNT), 2);
    assert_eq!(read(&mut guest, read_end, 8), 0);
    assert_eq!(guest.error(), 109);
    assert_eq!(guest.u32_at(COUNT), 0);
    assert_eq!(guest.call("CloseHandle", &[read_end]), 1);
}

fn duplicate(guest: &mut Guest, handle: u64) -> u64 {
    const CURRENT_PROCESS: u64 = u64::MAX;
    const DUPLICATE_SAME_ACCESS: u64 = 2;
    const OUTPUT: u64 = SCRATCH + 16;
    assert_eq!(
        guest.call(
            "DuplicateHandle",
            &[
                CURRENT_PROCESS,
                handle,
                CURRENT_PROCESS,
                OUTPUT,
                0,
                0,
                DUPLICATE_SAME_ACCESS
            ],
        ),
        1
    );
    let duplicate = guest.u64_at(OUTPUT);
    assert_ne!(handle, duplicate);
    duplicate
}

#[test]
fn duplicate_reader_keeps_kernel_and_crt_writes_alive() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    let reader = duplicate(&mut guest, read_end);
    let crt_writer = duplicate(&mut guest, write_end);
    let writer_fd = guest.call("_open_osfhandle", &[crt_writer, 0x8000]) & 0xffff_ffff;
    assert_ne!(writer_fd, u32::MAX as u64);
    assert_eq!(guest.call("CloseHandle", &[read_end]), 1);

    assert_eq!(write(&mut guest, write_end, b"K"), 1);
    guest.memory.write_bytes(BUFFER, b"C").unwrap();
    assert_eq!(guest.call("_write", &[writer_fd, BUFFER, 1]), 1);
    assert_eq!(read(&mut guest, reader, 2), 1);
    assert_eq!(guest.u32_at(COUNT), 2);
    let mut bytes = [0; 2];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"KC");

    assert_eq!(guest.call("CloseHandle", &[reader]), 1);
    assert_eq!(write(&mut guest, write_end, b"K"), 0);
    assert_eq!(guest.error(), 109); // ERROR_BROKEN_PIPE
    assert_eq!(
        guest.call("_write", &[writer_fd, BUFFER, 1]) & 0xffff_ffff,
        0xffff_ffff
    );
    let errno = guest.call("_errno", &[]);
    assert_eq!(guest.u32_at(errno), 32); // EPIPE
    assert_eq!(guest.call("_close", &[writer_fd]), 0);
    assert_eq!(guest.call("CloseHandle", &[write_end]), 1);
}

#[test]
fn closing_a_crt_writer_keeps_the_duplicated_writer_connected_until_its_close() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    let writer = duplicate(&mut guest, write_end);
    let writer_fd = guest.call("_open_osfhandle", &[write_end, 0x8000]) & 0xffff_ffff;
    assert_ne!(writer_fd, u32::MAX as u64);
    assert_eq!(guest.call("_close", &[writer_fd]), 0);

    // An empty connected pipe follows the runtime's nonblocking policy.
    assert_eq!(read(&mut guest, read_end, 1), 0);
    assert_eq!(guest.error(), 50); // ERROR_NOT_SUPPORTED
    assert_eq!(write(&mut guest, writer, b"Z"), 1);
    assert_eq!(guest.call("CloseHandle", &[writer]), 1);

    // The last close permits the buffered byte to drain, then reports the broken pipe.
    assert_eq!(read(&mut guest, read_end, 1), 1);
    assert_eq!(guest.u32_at(COUNT), 1);
    assert_eq!(guest.memory.read_u8(BUFFER).unwrap(), b'Z');
    assert_eq!(read(&mut guest, read_end, 1), 0);
    assert_eq!(guest.error(), 109);
    assert_eq!(guest.u32_at(COUNT), 0);
    assert_eq!(guest.call("CloseHandle", &[read_end]), 1);
}

#[test]
fn peek_reports_without_taking() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    assert_eq!(write(&mut guest, write_end, b"peek"), 1);
    // Total bytes available at the fifth argument; the pipe keeps its bytes.
    const TOTAL: u64 = SCRATCH + 0x308;
    assert_eq!(
        guest.call("PeekNamedPipe", &[read_end, 0, 0, 0, TOTAL, 0]),
        1
    );
    assert_eq!(guest.u32_at(TOTAL), 4);
    assert_eq!(read(&mut guest, read_end, 8), 1);
    assert_eq!(guest.u32_at(COUNT), 4, "the peek took nothing");
    // The write end cannot peek, and a file handle is not a pipe.
    assert_eq!(
        guest.call("PeekNamedPipe", &[write_end, 0, 0, 0, TOTAL, 0]),
        0
    );
    assert_eq!(
        guest.call("GetLastError", &[]) & 0xFFFF_FFFF,
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("PeekNamedPipe", &[0xDEAD, 0, 0, 0, TOTAL, 0]), 0);
    assert_eq!(
        guest.call("GetLastError", &[]) & 0xFFFF_FFFF,
        ERROR_INVALID_HANDLE
    );
    assert_eq!(guest.call("CloseHandle", &[read_end]), 1);
    assert_eq!(guest.call("CloseHandle", &[write_end]), 1);
}

/// `_open_osfhandle` of a kernel file object: the CRT descriptor reads and
/// writes the same bytes at the same position the kernel handle tracks, as
/// spawn redirection needs when a file stands in for a pipe.
#[test]
fn osfhandle_wraps_a_kernel_file() {
    const NAME: u64 = SCRATCH + 0x400;
    const COUNT_AT: u64 = SCRATCH + 0x700;
    let mut guest = Guest::new(IMPORTS, &[]);
    // A file with content the kernel wrote.
    guest.memory.write_bytes(NAME, b"inter.bin\0").unwrap();
    let handle = guest.call("CreateFileA", &[NAME, 0x4000_0000, 3, 0, 2, 0, 0]);
    assert_ne!(handle, u64::MAX);
    guest.memory.write_bytes(BUFFER, b"interop!").unwrap();
    assert_eq!(
        guest.call("WriteFile", &[handle, BUFFER, 8, COUNT_AT, 0]),
        1
    );
    assert_eq!(guest.call("CloseHandle", &[handle]), 1);
    // Reopen for reading and writing and wrap the handle as a descriptor.
    let handle = guest.call("CreateFileA", &[NAME, 0xC000_0000, 3, 0, 3, 0, 0]);
    assert_ne!(handle, u64::MAX);
    let fd = guest.call("_open_osfhandle", &[handle, 0]) & 0xFFFF_FFFF;
    assert_ne!(fd as i32, -1);
    assert_eq!(guest.call("_get_osfhandle", &[fd]), handle);
    // Two bytes through the CRT, then the kernel reads on from the shared
    // position — one position, both worlds.
    assert_eq!(guest.call("_read", &[fd, BUFFER, 2]) & 0xFFFF_FFFF, 2);
    let mut verify = [0u8; 8];
    guest.memory.read_bytes(BUFFER, &mut verify).unwrap();
    assert_eq!(&verify[..2], b"in");
    assert_eq!(guest.call("ReadFile", &[handle, BUFFER, 3, COUNT_AT, 0]), 1);
    assert_eq!(guest.u32_at(COUNT_AT), 3);
    guest.memory.read_bytes(BUFFER, &mut verify).unwrap();
    assert_eq!(&verify[..3], b"ter");
    // A CRT write lands where the kernel read ended, and the kernel
    // position climbs with it: one byte remains of the file afterwards.
    guest.memory.write_bytes(BUFFER, b"XY").unwrap();
    assert_eq!(guest.call("_write", &[fd, BUFFER, 2]) & 0xFFFF_FFFF, 2);
    assert_eq!(guest.call("ReadFile", &[handle, BUFFER, 8, COUNT_AT, 0]), 1);
    assert_eq!(guest.u32_at(COUNT_AT), 1);
    guest.memory.read_bytes(BUFFER, &mut verify).unwrap();
    assert_eq!(&verify[..1], b"!");
    // The CRT owns the handle now: closing the descriptor closes it.
    assert_eq!(guest.call("_close", &[fd]) & 0xFFFF_FFFF, 0);
    assert_eq!(guest.call("CloseHandle", &[handle]), 0);
    // And the content is what both worlds wrote, in order.
    let check = guest.call("CreateFileA", &[NAME, 0x8000_0000, 3, 0, 3, 0, 0]);
    assert_ne!(check, u64::MAX);
    assert_eq!(guest.call("ReadFile", &[check, BUFFER, 8, COUNT_AT, 0]), 1);
    assert_eq!(guest.u32_at(COUNT_AT), 8);
    guest.memory.read_bytes(BUFFER, &mut verify).unwrap();
    assert_eq!(&verify, b"interXY!");
    assert_eq!(guest.call("CloseHandle", &[check]), 1);
}

const PIPE_API: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreateNamedPipeA"),
    (KERNEL32, "CreateNamedPipeW"),
    (KERNEL32, "CreateFileA"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "ConnectNamedPipe"),
    (KERNEL32, "DisconnectNamedPipe"),
    (KERNEL32, "PeekNamedPipe"),
    (KERNEL32, "WaitNamedPipeA"),
    (KERNEL32, "WaitNamedPipeW"),
    (KERNEL32, "SetNamedPipeHandleState"),
    (KERNEL32, "TransactNamedPipe"),
    (KERNEL32, "CallNamedPipeA"),
    (KERNEL32, "CallNamedPipeW"),
    (KERNEL32, "ReadFile"),
    (KERNEL32, "WriteFile"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "CreateThread"),
    (KERNEL32, "WaitForSingleObject"),
    (KERNEL32, "ExitThread"),
];

const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_FILE_NOT_FOUND: u64 = 2;
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_BROKEN_PIPE: u64 = 109;
const ERROR_INVALID_NAME: u64 = 123;

fn wide(guest: &mut Guest, address: u64, text: &str) -> u64 {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
    address
}

fn narrow(guest: &mut Guest, address: u64, text: &str) -> u64 {
    guest.memory.write_bytes(address, text.as_bytes()).unwrap();
    guest
        .memory
        .write_u8(address + text.len() as u64, 0)
        .unwrap();
    address
}

#[test]
fn named_pipe_server_instance_and_modes() {
    let mut guest = Guest::new(PIPE_API, &[]);
    let name_a = SCRATCH + 0x500;
    let name_w = SCRATCH + 0x700;
    let unknown_w = SCRATCH + 0x900;
    let mode = SCRATCH + 0xB00;
    narrow(&mut guest, name_a, r"\\.\pipe\xenora-subset");
    wide(&mut guest, name_w, r"\\.\pipe\xenora-subset");
    wide(&mut guest, unknown_w, r"\\.\pipe\xenora-absent");

    // An inbound server instance is created and becomes visible to
    // WaitNamedPipeW.
    let server = guest.call("CreateNamedPipeA", &[name_a, 1, 0, 1, 0, 0, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("WaitNamedPipeW", &[name_w, 0]), 1);

    // A second instance and a duplicate first instance fail explicitly.
    assert_eq!(
        guest.call("CreateNamedPipeA", &[name_a, 1, 0, 1, 0, 0, 0, 0]),
        INVALID_HANDLE_VALUE
    );
    assert_eq!(
        guest.call("GetLastError", &[]),
        231 // ERROR_PIPE_BUSY: the declared instance limit is one
    );
    assert_eq!(
        guest.call(
            "CreateNamedPipeA",
            &[name_a, 1 | 0x8_0000, 0, 1, 0, 0, 0, 0]
        ),
        INVALID_HANDLE_VALUE
    );
    assert_eq!(guest.call("GetLastError", &[]), ERROR_ACCESS_DENIED);
    // Another instance of the same name must use compatible access.
    assert_eq!(
        guest.call("CreateNamedPipeA", &[name_a, 3, 0, 1, 0, 0, 0, 0]),
        INVALID_HANDLE_VALUE
    );
    assert_eq!(guest.call("GetLastError", &[]), ERROR_ACCESS_DENIED);
    // A name outside the local pipe namespace is not a pipe at all.
    let foreign = SCRATCH + 0xE00;
    narrow(&mut guest, foreign, r"\\server\pipe\xenora");
    assert_eq!(
        guest.call("CreateNamedPipeA", &[foreign, 1, 0, 1, 0, 0, 0, 0]),
        INVALID_HANDLE_VALUE
    );
    assert_eq!(guest.call("GetLastError", &[]), ERROR_INVALID_NAME);

    // Unknown names report the documented lookup failure.
    assert_eq!(guest.call("WaitNamedPipeW", &[unknown_w, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), ERROR_FILE_NOT_FOUND);

    // Byte-type pipes cannot switch to message-read mode.
    guest.memory.write_u32(mode, 2).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[server, mode, 0, 0]),
        0
    );
    assert_eq!(guest.call("GetLastError", &[]), ERROR_INVALID_PARAMETER);

    guest.memory.write_u32(mode, 0).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[server, mode, 0, 0]),
        1
    );
    guest.memory.write_u32(mode, 3).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[server, mode, 0, 0]),
        0
    );
    assert_eq!(guest.call("GetLastError", &[]), ERROR_INVALID_PARAMETER);

    // A non-pipe handle is rejected.
    assert_eq!(guest.call("SetNamedPipeHandleState", &[0x1234, 0, 0, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), ERROR_INVALID_HANDLE);

    // An outbound server cannot write until a client has connected.
    let out_name = SCRATCH + 0xD00;
    narrow(&mut guest, out_name, r"\\.\pipe\xenora-outbound");
    let outbound = guest.call("CreateNamedPipeA", &[out_name, 2, 0, 1, 0, 0, 0, 0]);
    assert_ne!(outbound, INVALID_HANDLE_VALUE);
    guest.memory.write_bytes(BUFFER, b"payload").unwrap();
    assert_eq!(guest.call("WriteFile", &[outbound, BUFFER, 7, COUNT, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 233); // ERROR_PIPE_NOT_CONNECTED
    assert_eq!(guest.call("CloseHandle", &[outbound]), 1);

    // Closing the last server handle removes the name.
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
    assert_eq!(guest.call("WaitNamedPipeW", &[name_w, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), ERROR_FILE_NOT_FOUND);
}

#[test]
fn named_duplex_message_pipe_reconnect_and_peer_close() {
    let mut guest = Guest::new(PIPE_API, &[]);
    let name_a = SCRATCH + 0x500;
    let name_w = SCRATCH + 0x700;
    let mode = SCRATCH + 0xb00;
    narrow(&mut guest, name_a, r"\\.\pipe\XENORA-MESSAGE");
    wide(&mut guest, name_w, r"\\.\pipe\xenora-message");
    // PIPE_ACCESS_DUPLEX, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE.
    let server = guest.call("CreateNamedPipeW", &[name_w, 3, 6, 2, 32, 32, 10, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    let second = guest.call("CreateNamedPipeA", &[name_a, 3, 6, 2, 32, 32, 10, 0]);
    assert_ne!(second, INVALID_HANDLE_VALUE);
    assert_eq!(
        guest.call("CreateNamedPipeA", &[name_a, 3, 6, 2, 32, 32, 0, 0]),
        INVALID_HANDLE_VALUE
    );
    assert_eq!(guest.error(), 231);
    assert_eq!(guest.call("CloseHandle", &[second]), 1);
    let client = guest.call("CreateFileA", &[name_a, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 535); // ERROR_PIPE_CONNECTED
    assert_eq!(guest.call("WaitNamedPipeA", &[name_a, 1]), 0);
    assert_eq!(guest.error(), 121); // ERROR_SEM_TIMEOUT
    guest.memory.write_u32(mode, 2).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[client, mode, 0, 0]),
        1
    );
    assert_eq!(write(&mut guest, client, b"hello"), 1);
    assert_eq!(write(&mut guest, client, b"world"), 1);
    let total = COUNT + 8;
    let left = total + 8;
    assert_eq!(
        guest.call("PeekNamedPipe", &[server, BUFFER, 2, COUNT, total, left]),
        1
    );
    assert_eq!(guest.u32_at(COUNT), 2);
    assert_eq!(guest.u32_at(total), 10);
    assert_eq!(guest.u32_at(left), 3);
    assert_eq!(read(&mut guest, server, 2), 0);
    assert_eq!(guest.error(), 234); // ERROR_MORE_DATA
    assert_eq!(guest.u32_at(COUNT), 2);
    assert_eq!(read(&mut guest, server, 16), 1);
    assert_eq!(guest.u32_at(COUNT), 3);
    let mut bytes = [0; 3];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"llo");
    assert_eq!(read(&mut guest, server, 16), 1);
    assert_eq!(guest.u32_at(COUNT), 5);
    assert_eq!(write(&mut guest, server, b"reply"), 1);
    assert_eq!(read(&mut guest, client, 16), 1);
    assert_eq!(guest.u32_at(COUNT), 5);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(write(&mut guest, server, b"lost"), 0);
    assert_eq!(guest.error(), ERROR_BROKEN_PIPE);
    assert_eq!(guest.call("DisconnectNamedPipe", &[server]), 1);
    assert_eq!(guest.call("WaitNamedPipeA", &[name_a, 0]), 1);
    let second_client = guest.call("CreateFileA", &[name_a, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(second_client, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
    assert_eq!(write(&mut guest, second_client, b"lost"), 0);
    assert_eq!(guest.error(), ERROR_BROKEN_PIPE);
    assert_eq!(guest.call("CloseHandle", &[second_client]), 1);
}

#[test]
fn crt_dup_and_dup2_keep_reader_alive_until_each_reference_closes() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (read_end, write_end) = pipe(&mut guest);
    let fd = guest.call("_open_osfhandle", &[read_end, 0]) & 0xffff_ffff;
    let duplicate = guest.call("_dup", &[fd]) & 0xffff_ffff;
    assert_ne!(duplicate, u32::MAX as u64);
    assert_eq!(guest.call("_dup2", &[duplicate, 20]) & 0xffff_ffff, 20);
    assert_eq!(guest.call("_close", &[fd]), 0);
    assert_eq!(write(&mut guest, write_end, b"a"), 1);
    assert_eq!(guest.call("_close", &[duplicate]), 0);
    assert_eq!(write(&mut guest, write_end, b"b"), 1);
    assert_eq!(guest.call("_close", &[20]), 0);
    assert_eq!(write(&mut guest, write_end, b"c"), 0);
    assert_eq!(guest.error(), ERROR_BROKEN_PIPE);
    assert_eq!(guest.call("CloseHandle", &[write_end]), 1);
}

#[test]
fn named_pipe_nonblocking_reconnect_reports_availability_once() {
    let mut guest = Guest::new(PIPE_API, &[]);
    let server_name = SCRATCH + 0x500;
    let client_name = SCRATCH + 0x700;
    wide(&mut guest, server_name, r"\\.\PIPE\Xenora-Nowait");
    wide(&mut guest, client_name, r"\\.\PiPe\xenora-NOWAIT");
    // PIPE_ACCESS_DUPLEX | PIPE_NOWAIT, with byte-type queues.
    let server = guest.call("CreateNamedPipeW", &[server_name, 3, 1, 1, 32, 32, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 536); // ERROR_PIPE_LISTENING
    let client = guest.call("CreateFileW", &[client_name, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 535); // ERROR_PIPE_CONNECTED
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 232); // ERROR_NO_DATA
    assert_eq!(guest.call("DisconnectNamedPipe", &[server]), 1);
    // The first nonblocking call after disconnect succeeds even without a
    // client; another attempt waits in the documented listening state.
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 1);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 536);
    let client = guest.call("CreateFileW", &[client_name, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 535);
    assert_eq!(guest.call("DisconnectNamedPipe", &[server]), 1);
    // If a client opens just after disconnect, the server sees that client
    // instead of reporting its previous disconnected state.
    let next_client = guest.call("CreateFileW", &[client_name, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(next_client, INVALID_HANDLE_VALUE);
    assert_eq!(guest.call("ConnectNamedPipe", &[server, 0]), 0);
    assert_eq!(guest.error(), 535);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[next_client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn transact_named_pipe_round_trip_and_more_data() {
    const IN: u64 = SCRATCH + 0x120;
    const OUT: u64 = SCRATCH + 0x180;
    const READ_COUNT: u64 = SCRATCH + 0x308;
    const MODE: u64 = SCRATCH + 0x310;
    let mut guest = Guest::new(PIPE_API, &[]);
    let name = narrow(&mut guest, SCRATCH + 0x500, r"\\.\pipe\xenora-transact");
    let server = guest.call("CreateNamedPipeA", &[name, 3, 6, 1, 32, 32, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    let client = guest.call("CreateFileA", &[name, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, INVALID_HANDLE_VALUE);
    guest.memory.write_u32(MODE, 2).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[client, MODE, 0, 0]),
        1
    );

    // The response is already in the server-to-client message queue. The
    // transaction writes one complete request message and consumes exactly
    // one response message.
    assert_eq!(write(&mut guest, server, b"pong"), 1);
    guest.memory.write_bytes(IN, b"ping").unwrap();
    assert_eq!(
        guest.call("TransactNamedPipe", &[client, IN, 4, OUT, 4, READ_COUNT, 0]),
        1
    );
    assert_eq!(guest.u32_at(READ_COUNT), 4);
    let mut bytes = [0; 4];
    guest.memory.read_bytes(OUT, &mut bytes).unwrap();
    assert_eq!(&bytes, b"pong");
    assert_eq!(read(&mut guest, server, 4), 1);
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"ping");

    // A short transaction buffer reports ERROR_MORE_DATA, returns the bytes
    // copied and leaves the remainder available for a following read.
    assert_eq!(write(&mut guest, server, b"abcdef"), 1);
    guest.memory.write_bytes(IN, b"next").unwrap();
    assert_eq!(
        guest.call("TransactNamedPipe", &[client, IN, 4, OUT, 2, READ_COUNT, 0]),
        0
    );
    assert_eq!(guest.error(), 234);
    assert_eq!(guest.u32_at(READ_COUNT), 2);
    guest.memory.read_bytes(OUT, &mut bytes[..2]).unwrap();
    assert_eq!(&bytes[..2], b"ab");
    assert_eq!(read(&mut guest, client, 4), 1);
    assert_eq!(guest.u32_at(COUNT), 4);
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"cdef");

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn call_named_pipe_writes_one_request_and_closes_its_client() {
    const IN: u64 = SCRATCH + 0x120;
    const READ_COUNT: u64 = SCRATCH + 0x308;
    let mut guest = Guest::new(PIPE_API, &[]);
    let name = narrow(&mut guest, SCRATCH + 0x500, r"\\.\pipe\xenora-call");
    let server = guest.call("CreateNamedPipeA", &[name, 3, 6, 1, 32, 32, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    guest.memory.write_bytes(IN, b"ping").unwrap();

    // A zero-sized output buffer completes as soon as the request is written.
    // The helper still has to open its own client, write one complete message
    // and close that client before returning.
    assert_eq!(
        guest.call("CallNamedPipeA", &[name, IN, 4, 0, 0, READ_COUNT, 1_000]),
        1
    );
    assert_eq!(guest.u32_at(READ_COUNT), 0);
    assert_eq!(read(&mut guest, server, 4), 1);
    assert_eq!(guest.u32_at(COUNT), 4);
    let mut bytes = [0; 4];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"ping");
    // The temporary client is gone. The server still has to complete its
    // normal disconnect/reuse cycle before the instance is available again.
    assert_eq!(guest.call("DisconnectNamedPipe", &[server]), 1);
    assert_eq!(guest.call("WaitNamedPipeA", &[name, 0]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn call_named_pipe_rejects_byte_pipes_and_busy_detached_waits() {
    const IN: u64 = SCRATCH + 0x120;
    const READ_COUNT: u64 = SCRATCH + 0x308;
    let mut guest = Guest::new(PIPE_API, &[]);
    let byte_name = wide(&mut guest, SCRATCH + 0x700, r"\\.\pipe\xenora-call-byte");
    let byte_server = guest.call("CreateNamedPipeW", &[byte_name, 3, 0, 1, 32, 32, 0, 0]);
    assert_ne!(byte_server, INVALID_HANDLE_VALUE);
    assert_eq!(
        guest.call("CallNamedPipeW", &[byte_name, IN, 0, 0, 0, READ_COUNT, 1]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    assert_eq!(guest.call("DisconnectNamedPipe", &[byte_server]), 1);
    assert_eq!(guest.call("WaitNamedPipeW", &[byte_name, 0]), 1);
    assert_eq!(guest.call("CloseHandle", &[byte_server]), 1);

    let busy_name = wide(&mut guest, SCRATCH + 0x900, r"\\.\pipe\xenora-call-busy");
    let server = guest.call("CreateNamedPipeW", &[busy_name, 3, 6, 1, 32, 32, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    let client = guest.call("CreateFileW", &[busy_name, 0xc000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, INVALID_HANDLE_VALUE);
    assert_eq!(
        guest.call("CallNamedPipeW", &[busy_name, IN, 0, 0, 0, READ_COUNT, 1]),
        0
    );
    assert_eq!(guest.error(), 231); // NMPWAIT_NOWAIT reports ERROR_PIPE_BUSY
    assert_eq!(
        guest.call("CallNamedPipeW", &[busy_name, IN, 0, 0, 0, READ_COUNT, 2]),
        0
    );
    assert_eq!(guest.error(), 121); // detached finite wait fails closed as a timeout
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn call_named_pipe_round_trip_across_guest_threads() {
    fn mov_rax(code: &mut Vec<u8>, value: u64) {
        code.extend([0x48, 0xB8]);
        code.extend(value.to_le_bytes());
    }
    fn mov_rcx(code: &mut Vec<u8>, value: u64) {
        code.extend([0x48, 0xB9]);
        code.extend(value.to_le_bytes());
    }
    fn mov_rdx(code: &mut Vec<u8>, value: u64) {
        code.extend([0x48, 0xBA]);
        code.extend(value.to_le_bytes());
    }
    fn mov_r8(code: &mut Vec<u8>, value: u64) {
        code.extend([0x49, 0xB8]);
        code.extend(value.to_le_bytes());
    }
    fn mov_r9(code: &mut Vec<u8>, value: u64) {
        code.extend([0x49, 0xB9]);
        code.extend(value.to_le_bytes());
    }
    fn call_import(code: &mut Vec<u8>, symbol: &str) {
        let index = PIPE_API
            .iter()
            .position(|(_, name)| *name == symbol)
            .unwrap();
        mov_rax(code, import_slot(PIPE_API, index));
        code.extend([0xFF, 0x10]); // call [rax]
    }
    fn load_handle(code: &mut Vec<u8>, slot: u64) {
        mov_rax(code, slot);
        code.extend([0x48, 0x8B, 0x08]); // mov rcx, [rax]
    }
    fn store_rax(code: &mut Vec<u8>, address: u64) {
        code.extend([0x48, 0x89, 0xC1]); // mov rcx, rax
        mov_rax(code, address);
        code.extend([0x48, 0x89, 0x08]); // mov [rax], rcx
    }
    fn load_rax(code: &mut Vec<u8>, address: u64) {
        mov_rax(code, address);
        code.extend([0x48, 0x8B, 0x00]); // mov rax, [rax]
    }
    fn stack_u32(code: &mut Vec<u8>, offset: u8, value: u32) {
        code.extend([0x48, 0xC7, 0x44, 0x24, offset]);
        code.extend(value.to_le_bytes());
    }

    const IN: u64 = SCRATCH + 0x120;
    const SERVER_IN: u64 = SCRATCH + 0x140;
    const SERVER_OUT: u64 = SCRATCH + 0x160;
    const OUT: u64 = SCRATCH + 0x180;
    const READ_COUNT: u64 = SCRATCH + 0x308;
    const SERVER_COUNT: u64 = SCRATCH + 0x310;
    const RESULT: u64 = SCRATCH + 0x3C0;
    const SERVER_READ_RESULT: u64 = SCRATCH + 0x3C8;
    const SERVER_READ_ERROR: u64 = SCRATCH + 0x3D0;
    const CALL_ERROR: u64 = SCRATCH + 0x3D8;
    const SERVER_SLOT: u64 = SCRATCH + 0x398;
    const THREAD_SLOT: u64 = SCRATCH + 0x3A0;

    let mut guest = Guest::new(PIPE_API, &[]);
    let name = narrow(
        &mut guest,
        SCRATCH + 0x500,
        r"\\.\pipe\xenora-call-roundtrip",
    );
    let server = guest.call("CreateNamedPipeA", &[name, 3, 6, 1, 32, 32, 0, 0]);
    assert_ne!(server, INVALID_HANDLE_VALUE);
    guest.memory.write_u64(SERVER_SLOT, server).unwrap();
    guest.memory.write_bytes(IN, b"ping").unwrap();
    guest.memory.write_bytes(SERVER_OUT, b"pong").unwrap();

    const EXEC: u64 = 0x9_0000;
    const WORKER: u64 = EXEC + 0x200;
    guest
        .memory
        .map_region(EXEC, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
        .unwrap();

    // Server worker: read one request message, write one response message.
    let mut worker = vec![0x48, 0x83, 0xEC, 0x38]; // sub rsp, 0x38
    load_handle(&mut worker, SERVER_SLOT);
    mov_rdx(&mut worker, 0);
    call_import(&mut worker, "ConnectNamedPipe");
    load_handle(&mut worker, SERVER_SLOT);
    mov_rdx(&mut worker, SERVER_IN);
    mov_r8(&mut worker, 4);
    mov_r9(&mut worker, SERVER_COUNT);
    stack_u32(&mut worker, 0x20, 0);
    call_import(&mut worker, "ReadFile");
    store_rax(&mut worker, SERVER_READ_RESULT);
    call_import(&mut worker, "GetLastError");
    store_rax(&mut worker, SERVER_READ_ERROR);
    load_handle(&mut worker, SERVER_SLOT);
    mov_rdx(&mut worker, SERVER_OUT);
    mov_r8(&mut worker, 4);
    mov_r9(&mut worker, SERVER_COUNT);
    stack_u32(&mut worker, 0x20, 0);
    call_import(&mut worker, "WriteFile");
    mov_rcx(&mut worker, 0);
    call_import(&mut worker, "ExitThread");
    worker.push(0xF4);
    guest.memory.write_bytes(WORKER, &worker).unwrap();

    // Main thread: start the server worker and invoke the seven-argument
    // CallNamedPipeA service with the final three arguments on the stack.
    let mut main = vec![0x48, 0x83, 0xEC, 0x38];
    mov_rcx(&mut main, 0);
    mov_rdx(&mut main, 0);
    mov_r8(&mut main, WORKER);
    mov_r9(&mut main, 0);
    stack_u32(&mut main, 0x20, 0);
    stack_u32(&mut main, 0x28, 0);
    call_import(&mut main, "CreateThread");
    store_rax(&mut main, THREAD_SLOT);
    mov_rcx(&mut main, name);
    mov_rdx(&mut main, IN);
    mov_r8(&mut main, 4);
    mov_r9(&mut main, OUT);
    stack_u32(&mut main, 0x20, 4);
    stack_u32(&mut main, 0x28, READ_COUNT as u32);
    stack_u32(&mut main, 0x30, 1_000);
    call_import(&mut main, "CallNamedPipeA");
    store_rax(&mut main, RESULT);
    call_import(&mut main, "GetLastError");
    store_rax(&mut main, CALL_ERROR);
    load_handle(&mut main, THREAD_SLOT);
    mov_rdx(&mut main, u64::from(u32::MAX));
    call_import(&mut main, "WaitForSingleObject");
    load_handle(&mut main, THREAD_SLOT);
    call_import(&mut main, "CloseHandle");
    load_rax(&mut main, RESULT);
    main.extend([0x48, 0x83, 0xC4, 0x38, 0xF4]);
    guest.memory.write_bytes(EXEC, &main).unwrap();

    let report = guest.scheduled_entry(EXEC, 1, 30_000);
    assert_eq!(
        report.main.get(Register::Rax),
        1,
        "call error {}, server read result {}, server read error {}",
        guest.u64_at(CALL_ERROR),
        guest.u64_at(SERVER_READ_RESULT),
        guest.u64_at(SERVER_READ_ERROR)
    );
    assert_eq!(guest.u32_at(READ_COUNT), 4);
    assert_eq!(
        guest.u64_at(SERVER_READ_RESULT),
        1,
        "server read error {}",
        guest.u64_at(SERVER_READ_ERROR)
    );
    let mut bytes = [0; 4];
    guest.memory.read_bytes(OUT, &mut bytes).unwrap();
    assert_eq!(&bytes, b"pong");
    guest.memory.read_bytes(SERVER_IN, &mut bytes).unwrap();
    assert_eq!(&bytes, b"ping");

    assert_eq!(guest.call("DisconnectNamedPipe", &[server]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}
