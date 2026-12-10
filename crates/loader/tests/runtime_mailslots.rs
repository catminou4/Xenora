// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic guest calls for local mailslots. Expectations use Microsoft's
//! public CreateMailslot, GetMailslotInfo and SetMailslotInfo contracts.

mod support;

use support::{Guest, SCRATCH};
use xenora_loader::cpu::Register;
use xenora_loader::memory::MemoryPermissions;

const KERNEL32: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreateMailslotA"),
    (KERNEL32, "CreateMailslotW"),
    (KERNEL32, "CreateFileA"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "ReadFile"),
    (KERNEL32, "WriteFile"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "GetMailslotInfo"),
    (KERNEL32, "SetMailslotInfo"),
    (KERNEL32, "CreateThread"),
    (KERNEL32, "ExitThread"),
];

const NAME: u64 = SCRATCH + 0x100;
const BUFFER: u64 = SCRATCH + 0x300;
const COUNT: u64 = SCRATCH + 0x380;
const MAX_OUT: u64 = SCRATCH + 0x390;
const NEXT_OUT: u64 = SCRATCH + 0x394;
const COUNT_OUT: u64 = SCRATCH + 0x398;
const TIMEOUT_OUT: u64 = SCRATCH + 0x39c;
const GENERIC_WRITE: u64 = 0x4000_0000;
const FILE_SHARE_READ: u64 = 1;
const OPEN_EXISTING: u64 = 3;
const ERROR_ALREADY_EXISTS: u64 = 183;
const ERROR_INSUFFICIENT_BUFFER: u64 = 122;
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_SEM_TIMEOUT: u64 = 121;

fn narrow(guest: &mut Guest, address: u64, text: &str) {
    guest.memory.write_bytes(address, text.as_bytes()).unwrap();
    guest
        .memory
        .write_u8(address + text.len() as u64, 0)
        .unwrap();
}

fn wide(guest: &mut Guest, address: u64, text: &str) {
    for (index, unit) in text.encode_utf16().enumerate() {
        guest
            .memory
            .write_u16(address + 2 * index as u64, unit)
            .unwrap();
    }
    guest
        .memory
        .write_u16(address + 2 * text.encode_utf16().count() as u64, 0)
        .unwrap();
}

fn write(guest: &mut Guest, client: u64, bytes: &[u8]) -> u64 {
    guest.memory.write_bytes(BUFFER, bytes).unwrap();
    guest.call("WriteFile", &[client, BUFFER, bytes.len() as u64, COUNT, 0])
}

fn read(guest: &mut Guest, server: u64, count: u64) -> u64 {
    guest.call("ReadFile", &[server, BUFFER, count, COUNT, 0])
}

fn info(guest: &mut Guest, server: u64) -> u64 {
    guest.call(
        "GetMailslotInfo",
        &[server, MAX_OUT, NEXT_OUT, COUNT_OUT, TIMEOUT_OUT],
    )
}

#[test]
fn mailslot_datagrams_info_and_validation() {
    let mut guest = Guest::new(IMPORTS, &[]);
    narrow(&mut guest, NAME, r"\\.\mailslot\xenora-test");
    let server = guest.call("CreateMailslotA", &[NAME, 8, 0, 0]);
    assert_ne!(server, u64::MAX);
    assert_eq!(guest.call("CreateMailslotA", &[NAME, 8, 0, 0]), u64::MAX);
    assert_eq!(guest.error(), ERROR_ALREADY_EXISTS);

    assert_eq!(info(&mut guest, server), 1);
    assert_eq!(guest.u32_at(MAX_OUT), 8);
    assert_eq!(guest.u32_at(NEXT_OUT), u32::MAX);
    assert_eq!(guest.u32_at(COUNT_OUT), 0);
    assert_eq!(guest.u32_at(TIMEOUT_OUT), 0);
    assert_eq!(guest.call("GetMailslotInfo", &[server, 1, 0, 0, 0]), 0);
    assert_eq!(guest.error(), 998);

    // An empty queue and a zero timeout return immediately as a timeout.
    assert_eq!(read(&mut guest, server, 8), 0);
    assert_eq!(guest.error(), ERROR_SEM_TIMEOUT);

    assert_eq!(
        guest.call(
            "CreateFileA",
            &[NAME, GENERIC_WRITE, 0, 0, OPEN_EXISTING, 0, 0],
        ),
        u64::MAX
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    assert_eq!(
        guest.call(
            "CreateFileA",
            &[NAME, 0, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0],
        ),
        u64::MAX
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    let client = guest.call(
        "CreateFileA",
        &[NAME, GENERIC_WRITE, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0],
    );
    assert_ne!(client, u64::MAX);
    assert_eq!(write(&mut guest, client, b"abcd"), 1);
    assert_eq!(guest.u32_at(COUNT), 4);
    assert_eq!(write(&mut guest, client, b"xyz"), 1);
    // A message over the server's maximum is refused before anything queues.
    assert_eq!(write(&mut guest, client, b"123456789"), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    assert_eq!(info(&mut guest, server), 1);
    assert_eq!(guest.u32_at(MAX_OUT), 8);
    assert_eq!(guest.u32_at(NEXT_OUT), 4);
    assert_eq!(guest.u32_at(COUNT_OUT), 2);

    // A short read reports the required size error and does not consume the datagram.
    assert_eq!(read(&mut guest, server, 3), 0);
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);
    assert_eq!(info(&mut guest, server), 1);
    assert_eq!(guest.u32_at(NEXT_OUT), 4);
    assert_eq!(guest.u32_at(COUNT_OUT), 2);

    assert_eq!(read(&mut guest, server, 4), 1);
    assert_eq!(guest.u32_at(COUNT), 4);
    let mut bytes = [0; 4];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abcd");
    assert_eq!(read(&mut guest, server, 3), 1);
    assert_eq!(guest.u32_at(COUNT), 3);
    guest.memory.read_bytes(BUFFER, &mut bytes[..3]).unwrap();
    assert_eq!(&bytes[..3], b"xyz");
    assert_eq!(info(&mut guest, server), 1);
    assert_eq!(guest.u32_at(NEXT_OUT), u32::MAX);
    assert_eq!(guest.u32_at(COUNT_OUT), 0);

    assert_eq!(guest.call("SetMailslotInfo", &[server, 25]), 1);
    assert_eq!(info(&mut guest, server), 1);
    assert_eq!(guest.u32_at(TIMEOUT_OUT), 25);
    // A finite wait needs the guest scheduler; a detached direct service call
    // fails closed instead of pretending to wait.
    assert_eq!(read(&mut guest, server, 8), 0);
    assert_eq!(guest.error(), 50);
    // Closing the last server deletes that mailslot instance. An already open
    // client must not attach to a different server that later reuses the name.
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
    let replacement = guest.call("CreateMailslotA", &[NAME, 8, 0, 0]);
    assert_ne!(replacement, u64::MAX);
    assert_eq!(write(&mut guest, client, b"lost"), 0);
    assert_eq!(guest.error(), 109);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[replacement]), 1);
}

#[test]
fn wide_mailslot_round_trip() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide(&mut guest, NAME, r"\\.\MAILSLOT\abc\def\xenora-wide");
    let server = guest.call("CreateMailslotW", &[NAME, 0, 0, 0]);
    assert_ne!(server, u64::MAX);
    let client = guest.call(
        "CreateFileW",
        &[NAME, GENERIC_WRITE, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0],
    );
    assert_ne!(client, u64::MAX);
    assert_eq!(write(&mut guest, client, b"wide"), 1);
    assert_eq!(read(&mut guest, server, 8), 1);
    assert_eq!(guest.u32_at(COUNT), 4);
    let mut bytes = [0; 4];
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"wide");
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn finite_mailslot_read_timeout_expires_under_the_scheduler() {
    let mut guest = Guest::new(IMPORTS, &[]);
    narrow(&mut guest, NAME, r"\\.\mailslot\xenora-timeout");
    let server = guest.call("CreateMailslotA", &[NAME, 8, 10, 0]);
    assert_ne!(server, u64::MAX);
    let report = guest.scheduled("ReadFile", &[server, BUFFER, 8, COUNT, 0], 64, 20_000);
    assert_eq!(report.main.get(Register::Rax), 0);
    assert_eq!(guest.error(), ERROR_SEM_TIMEOUT);
    assert_eq!(guest.u32_at(COUNT), 0);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn a_writer_releases_a_blocked_mailslot_read() {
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
        let index = IMPORTS
            .iter()
            .position(|(_, name)| *name == symbol)
            .unwrap();
        mov_rax(code, support::import_slot(IMPORTS, index));
        code.extend([0xFF, 0x10]);
    }
    fn zero_stack_qword(code: &mut Vec<u8>, offset: u8) {
        code.extend([0x48, 0xC7, 0x44, 0x24, offset, 0, 0, 0, 0]);
    }
    fn store_rax(code: &mut Vec<u8>, address: u64) {
        code.extend([0x48, 0x89, 0xC1]);
        mov_rax(code, address);
        code.extend([0x48, 0x89, 0x08]);
    }

    for quantum in [1, 64] {
        const EXEC: u64 = 0x9_0000;
        const WORKER: u64 = EXEC + 0x200;
        const RESULT: u64 = SCRATCH + 0x3a0;
        let mut guest = Guest::new(IMPORTS, &[]);
        narrow(&mut guest, NAME, r"\\.\mailslot\xenora-wake");
        let server = guest.call("CreateMailslotA", &[NAME, 8, 1_000, 0]);
        assert_ne!(server, u64::MAX);
        let client = guest.call(
            "CreateFileA",
            &[NAME, GENERIC_WRITE, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0],
        );
        assert_ne!(client, u64::MAX);
        guest.memory.write_bytes(BUFFER, b"wake").unwrap();
        guest
            .memory
            .map_region(EXEC, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
            .unwrap();

        let mut worker = vec![0x48, 0x83, 0xEC, 0x38];
        worker.extend([0x48, 0x89, 0xCB]); // mov rbx, rcx (client handle)
        mov_rdx(&mut worker, BUFFER);
        mov_r8(&mut worker, 4);
        mov_r9(&mut worker, COUNT);
        worker.extend([0x48, 0x89, 0xD9]); // mov rcx, rbx
        zero_stack_qword(&mut worker, 0x20);
        call_import(&mut worker, "WriteFile");
        mov_rcx(&mut worker, 0);
        call_import(&mut worker, "ExitThread");
        worker.push(0xF4);
        guest.memory.write_bytes(WORKER, &worker).unwrap();

        let mut main = vec![0x48, 0x83, 0xEC, 0x38];
        mov_rcx(&mut main, 0);
        mov_rdx(&mut main, 0);
        mov_r8(&mut main, WORKER);
        mov_r9(&mut main, client);
        zero_stack_qword(&mut main, 0x20);
        zero_stack_qword(&mut main, 0x28);
        call_import(&mut main, "CreateThread");
        mov_rcx(&mut main, server);
        mov_rdx(&mut main, BUFFER);
        mov_r8(&mut main, 8);
        mov_r9(&mut main, COUNT);
        zero_stack_qword(&mut main, 0x20);
        call_import(&mut main, "ReadFile");
        store_rax(&mut main, RESULT);
        main.extend([0x48, 0x83, 0xC4, 0x38, 0xF4]);
        guest.memory.write_bytes(EXEC, &main).unwrap();

        let report = guest.scheduled_entry(EXEC, quantum, 30_000);
        assert!(matches!(
            report.outcome,
            xenora_loader::scheduler::Outcome::Halted
        ));
        assert_eq!(guest.u64_at(RESULT), 1, "quantum {quantum}");
        assert_eq!(guest.u32_at(COUNT), 4, "quantum {quantum}");
        let mut bytes = [0; 4];
        guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
        assert_eq!(&bytes, b"wake", "quantum {quantum}");
        assert_eq!(guest.call("CloseHandle", &[client]), 1);
        assert_eq!(guest.call("CloseHandle", &[server]), 1);
    }
}
