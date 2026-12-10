// SPDX-License-Identifier: GPL-3.0-or-later

//! Pending overlapped named-pipe operations, completion reporting and cancellation.

mod support;

use support::*;
use xenora_loader::cpu::Register;
use xenora_loader::memory::MemoryPermissions;

const KERNEL32: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreateNamedPipeW"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "ConnectNamedPipe"),
    (KERNEL32, "TransactNamedPipe"),
    (KERNEL32, "SetNamedPipeHandleState"),
    (KERNEL32, "ReadFile"),
    (KERNEL32, "WriteFile"),
    (KERNEL32, "ReadFileEx"),
    (KERNEL32, "WriteFileEx"),
    (KERNEL32, "SleepEx"),
    (KERNEL32, "GetOverlappedResult"),
    (KERNEL32, "GetOverlappedResultEx"),
    (KERNEL32, "CancelIo"),
    (KERNEL32, "CancelIoEx"),
    (KERNEL32, "CancelSynchronousIo"),
    (KERNEL32, "CreateIoCompletionPort"),
    (KERNEL32, "GetQueuedCompletionStatus"),
    (KERNEL32, "CreateEventW"),
    (KERNEL32, "CreateThread"),
    (KERNEL32, "WaitForSingleObject"),
    (KERNEL32, "ExitThread"),
    (KERNEL32, "CloseHandle"),
];

const BUFFER: u64 = SCRATCH + 0x300;
const FILE_FLAG_OVERLAPPED: u64 = 0x4000_0000;
const PIPE_ACCESS_DUPLEX: u64 = 3;
const ERROR_IO_PENDING: u64 = 997;
const ERROR_IO_INCOMPLETE: u64 = 996;
const ERROR_OPERATION_ABORTED: u64 = 995;
const STATUS_PENDING: u64 = 0x103;
const STATUS_CANCELLED: u64 = 0xC000_0120;

fn wide(guest: &mut Guest, address: u64, text: &str) -> u64 {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
    address
}

fn overlapped_pipe(guest: &mut Guest, name: &str) -> (u64, u64) {
    let name = wide(guest, SCRATCH + 0x700, name);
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

fn completion_recorder(bytes_out: u64, overlapped_out: u64) -> Vec<u8> {
    let mut callback = vec![0x48, 0xB8];
    callback.extend(bytes_out.to_le_bytes());
    callback.extend([0x48, 0x89, 0x10, 0x48, 0xB8]);
    callback.extend(overlapped_out.to_le_bytes());
    callback.extend([0x4C, 0x89, 0x00, 0xC3]);
    callback
}

fn zero_overlapped(guest: &mut Guest, address: u64) {
    guest.memory.write_bytes(address, &[0; 32]).unwrap();
}

#[test]
fn overlapped_pipe_write_pends_then_get_overlapped_result_reports_completion() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (server, client) = overlapped_pipe(&mut guest, r"\\.\pipe\xenora-async-write");
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    zero_overlapped(&mut guest, overlapped);
    guest.memory.write_bytes(BUFFER, b"pipe!").unwrap();

    assert_eq!(
        guest.call("WriteFile", &[server, BUFFER, 5, count, overlapped]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    assert_eq!(guest.u64_at(overlapped), STATUS_PENDING);
    assert_eq!(guest.u64_at(overlapped + 8), 0);
    assert_eq!(
        guest.call("GetOverlappedResult", &[server, overlapped, count, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_INCOMPLETE);

    let report = guest.scheduled(
        "GetOverlappedResult",
        &[server, overlapped, count, 0],
        1,
        1_000,
    );
    assert_eq!(report.main.get(Register::Rax), 1);
    assert_eq!(guest.u32_at(count), 5);
    assert_eq!(guest.u64_at(overlapped), 0);
    assert_eq!(guest.u64_at(overlapped + 8), 5);

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn cancel_io_ex_completes_a_pending_pipe_read_as_aborted() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (server, client) = overlapped_pipe(&mut guest, r"\\.\pipe\xenora-async-cancel");
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    zero_overlapped(&mut guest, overlapped);

    assert_eq!(
        guest.call("ReadFile", &[server, BUFFER, 8, count, overlapped]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    assert_eq!(
        guest.call("GetOverlappedResultEx", &[server, overlapped, count, 0, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_INCOMPLETE);

    assert_eq!(guest.on(THREAD_B).call("CancelIo", &[server]), 1);
    assert_eq!(
        guest
            .on(THREAD_A)
            .call("GetOverlappedResult", &[server, overlapped, count, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_INCOMPLETE);

    assert_eq!(guest.call("CancelIoEx", &[server, overlapped]), 1);
    assert_eq!(
        guest.call("GetOverlappedResult", &[server, overlapped, count, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_OPERATION_ABORTED);
    assert_eq!(guest.u32_at(count), 0);
    assert_eq!(guest.u64_at(overlapped), STATUS_CANCELLED);
    assert_eq!(guest.u64_at(overlapped + 8), 0);

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn overlapped_connect_pends_until_a_client_opens_the_pipe() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let name = wide(
        &mut guest,
        SCRATCH + 0x700,
        r"\\.\pipe\xenora-async-connect",
    );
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
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    zero_overlapped(&mut guest, overlapped);

    assert_eq!(guest.call("ConnectNamedPipe", &[server, overlapped]), 0);
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    assert_eq!(guest.u64_at(overlapped), STATUS_PENDING);
    let client = guest.call(
        "CreateFileW",
        &[name, 0xC000_0000, 0, 0, 3, FILE_FLAG_OVERLAPPED, 0],
    );
    assert_ne!(client, u64::MAX);

    let report = guest.scheduled(
        "GetOverlappedResult",
        &[server, overlapped, count, 0],
        1,
        1_000,
    );
    assert_eq!(report.main.get(Register::Rax), 1);
    assert_eq!(guest.u32_at(count), 0);
    assert_eq!(guest.u64_at(overlapped), 0);

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn pipe_completion_posts_iocp_unless_the_overlapped_event_low_bit_is_set() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let (server, client) = overlapped_pipe(&mut guest, r"\\.\pipe\xenora-async-iocp");
    let port = guest.call("CreateIoCompletionPort", &[server, 0, 0x5A5A, 0]);
    assert_ne!(port, 0);
    assert_ne!(port, u64::MAX);
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    let packet = SCRATCH + 0x200;
    zero_overlapped(&mut guest, overlapped);
    guest.memory.write_bytes(BUFFER, b"iocp").unwrap();

    assert_eq!(
        guest.call("WriteFile", &[server, BUFFER, 4, count, overlapped]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    let report = guest.scheduled(
        "GetQueuedCompletionStatus",
        &[port, packet, packet + 8, packet + 16, 0],
        1,
        1_000,
    );
    assert_eq!(report.main.get(Register::Rax), 1);
    assert_eq!(guest.u32_at(packet), 4);
    assert_eq!(guest.u64_at(packet + 8), 0x5A5A);
    assert_eq!(guest.u64_at(packet + 16), overlapped);

    let event = guest.call("CreateEventW", &[0, 0, 0, 0]);
    assert_ne!(event, 0);
    let suppressed = SCRATCH + 0x120;
    zero_overlapped(&mut guest, suppressed);
    guest.memory.write_u64(suppressed + 24, event | 1).unwrap();
    assert_eq!(
        guest.call("WriteFile", &[server, BUFFER, 4, count, suppressed]),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    let report = guest.scheduled(
        "GetOverlappedResult",
        &[server, suppressed, count, 0],
        1,
        1_000,
    );
    assert_eq!(report.main.get(Register::Rax), 1);
    assert_eq!(guest.u32_at(count), 4);
    assert_eq!(
        guest.call(
            "GetQueuedCompletionStatus",
            &[port, packet, packet + 8, packet + 16, 0]
        ),
        0
    );
    assert_eq!(guest.error(), 258);

    assert_eq!(guest.call("CloseHandle", &[event]), 1);
    assert_eq!(guest.call("CloseHandle", &[port]), 1);
    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn file_ex_completion_routines_complete_pipe_operations_at_alertable_waits() {
    let bytes_out = SCRATCH + 0x380;
    let overlapped_out = SCRATCH + 0x388;
    let mut guest = Guest::new(IMPORTS, &[completion_recorder(bytes_out, overlapped_out)]);
    let (server, client) = overlapped_pipe(&mut guest, r"\\.\pipe\xenora-file-ex");
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    zero_overlapped(&mut guest, overlapped);
    guest.memory.write_bytes(BUFFER, b"abc").unwrap();

    assert_eq!(
        guest.call("WriteFileEx", &[server, BUFFER, 3, overlapped, routine(0)]),
        1
    );
    assert_eq!(guest.u64_at(overlapped), STATUS_PENDING);
    let report = guest.scheduled("SleepEx", &[0, 1], 1, 2_000);
    assert_eq!(report.main.get(Register::Rax), 0xC0);
    assert_eq!(guest.u64_at(bytes_out), 3);
    assert_eq!(guest.u64_at(overlapped_out), overlapped);
    assert_eq!(guest.u64_at(overlapped), 0);
    assert_eq!(guest.u64_at(overlapped + 8), 3);
    assert_eq!(
        guest.call("ReadFile", &[client, BUFFER + 8, 8, count, 0]),
        1
    );
    assert_eq!(guest.u32_at(count), 3);
    let mut echoed = [0; 3];
    guest.memory.read_bytes(BUFFER + 8, &mut echoed).unwrap();
    assert_eq!(&echoed, b"abc");

    guest.memory.write_bytes(BUFFER, b"xy").unwrap();
    assert_eq!(guest.call("WriteFile", &[client, BUFFER, 2, count, 0]), 1);
    zero_overlapped(&mut guest, overlapped);
    assert_eq!(
        guest.call(
            "ReadFileEx",
            &[server, BUFFER + 16, 4, overlapped, routine(0)]
        ),
        1
    );
    let report = guest.scheduled("SleepEx", &[0, 1], 1, 2_000);
    assert_eq!(report.main.get(Register::Rax), 0xC0);
    assert_eq!(guest.u64_at(bytes_out), 2);
    assert_eq!(guest.u64_at(overlapped_out), overlapped);
    guest
        .memory
        .read_bytes(BUFFER + 16, &mut echoed[..2])
        .unwrap();
    assert_eq!(&echoed[..2], b"xy");

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn regular_file_ex_transfers_at_explicit_offsets_and_delivers_completion_routines() {
    fn mov_rax(code: &mut Vec<u8>, value: u64) {
        code.extend([0x48, 0xB8]);
        code.extend(value.to_le_bytes());
    }
    fn import_slot_address(symbol: &str) -> u64 {
        let index = IMPORTS
            .iter()
            .position(|(_, name)| *name == symbol)
            .unwrap();
        import_slot(IMPORTS, index)
    }
    fn file_ex_call(
        code: &mut Vec<u8>,
        write: bool,
        file_slot: u64,
        buffer: u64,
        count: u32,
        overlapped: u64,
        completion: u64,
    ) {
        mov_rax(code, file_slot);
        code.extend([0x48, 0x8B, 0x08]); // mov rcx, [rax]
        code.push(0xBA); // mov edx, buffer32
        code.extend((buffer as u32).to_le_bytes());
        code.extend([0x41, 0xB8]); // mov r8d, count
        code.extend(count.to_le_bytes());
        code.extend([0x41, 0xB9]); // mov r9d, overlapped32
        code.extend((overlapped as u32).to_le_bytes());
        mov_rax(code, completion);
        code.extend([0x48, 0x89, 0x44, 0x24, 0x20]); // mov [rsp+0x20], rax
        mov_rax(
            code,
            import_slot_address(if write { "WriteFileEx" } else { "ReadFileEx" }),
        );
        code.extend([0xFF, 0x10]); // call [rax]
    }
    fn sleep_alertable(code: &mut Vec<u8>) {
        code.extend([0x31, 0xC9]); // xor ecx, ecx
        code.push(0xBA); // mov edx, 1
        code.extend(1u32.to_le_bytes());
        mov_rax(code, import_slot_address("SleepEx"));
        code.extend([0xFF, 0x10]); // call [rax]
    }

    let bytes_out = SCRATCH + 0x380;
    let overlapped_out = SCRATCH + 0x388;
    let file_slot = SCRATCH + 0x390;
    let write_overlapped = SCRATCH + 0x100;
    let read_overlapped = SCRATCH + 0x140;
    let mut guest = Guest::new(IMPORTS, &[completion_recorder(bytes_out, overlapped_out)]);
    let path = wide(&mut guest, SCRATCH + 0x700, "regular-ex.bin");
    let file = guest.call(
        "CreateFileW",
        &[path, 0xC000_0000, 3, 0, 2, FILE_FLAG_OVERLAPPED, 0],
    );
    assert_ne!(file, u64::MAX);
    guest.memory.write_u64(file_slot, file).unwrap();
    zero_overlapped(&mut guest, write_overlapped);
    zero_overlapped(&mut guest, read_overlapped);
    guest.memory.write_u64(write_overlapped + 16, 2).unwrap();
    guest.memory.write_bytes(BUFFER, b"zz").unwrap();
    guest.memory.write_bytes(BUFFER + 16, &[0xAA; 4]).unwrap();

    let mut flow = vec![0x48, 0x83, 0xEC, 0x38]; // sub rsp, 0x38
    file_ex_call(
        &mut flow,
        true,
        file_slot,
        BUFFER,
        2,
        write_overlapped,
        routine(0),
    );
    sleep_alertable(&mut flow);
    file_ex_call(
        &mut flow,
        false,
        file_slot,
        BUFFER + 16,
        4,
        read_overlapped,
        routine(0),
    );
    sleep_alertable(&mut flow);
    flow.extend([0x48, 0x83, 0xC4, 0x38, 0xF4]); // add rsp, 0x38; hlt

    const EXEC: u64 = 0x9_0000;
    guest
        .memory
        .map_region(EXEC, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
        .unwrap();
    guest.memory.write_bytes(EXEC, &flow).unwrap();
    let report = guest.scheduled_entry(EXEC, 1, 20_000);

    assert_eq!(report.main.get(Register::Rax), 0xC0);
    assert_eq!(guest.u64_at(write_overlapped), 0);
    assert_eq!(guest.u64_at(write_overlapped + 8), 2);
    assert_eq!(guest.u64_at(read_overlapped), 0);
    assert_eq!(guest.u64_at(read_overlapped + 8), 4);
    assert_eq!(guest.u64_at(bytes_out), 4);
    assert_eq!(guest.u64_at(overlapped_out), read_overlapped);
    let mut content = [0; 4];
    guest.memory.read_bytes(BUFFER + 16, &mut content).unwrap();
    assert_eq!(&content, b"\0\0zz");

    assert_eq!(guest.call("CloseHandle", &[file]), 1);
}

#[test]
fn thread_exit_cancels_pending_pipe_io_initiated_by_that_thread() {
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
        mov_rax(code, import_slot(IMPORTS, index));
        code.extend([0xFF, 0x10]); // call [rax]
    }
    fn load_handle(code: &mut Vec<u8>, slot: u64) {
        mov_rax(code, slot);
        code.extend([0x48, 0x8B, 0x08]); // mov rcx, [rax]
    }

    let server_slot = SCRATCH + 0x398;
    let thread_slot = SCRATCH + 0x3A0;
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    let mut guest = Guest::new(IMPORTS, &[]);
    let (server, client) = overlapped_pipe(&mut guest, r"\\.\pipe\xenora-thread-exit-cancel");
    guest.memory.write_u64(server_slot, server).unwrap();
    zero_overlapped(&mut guest, overlapped);

    const EXEC: u64 = 0x9_0000;
    const WORKER: u64 = EXEC + 0x200;
    guest
        .memory
        .map_region(EXEC, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
        .unwrap();

    // The worker starts a genuinely pending overlapped pipe read and exits.
    let mut worker = vec![0x48, 0x83, 0xEC, 0x38]; // sub rsp, 0x38
    load_handle(&mut worker, server_slot);
    mov_rdx(&mut worker, BUFFER);
    mov_r8(&mut worker, 8);
    mov_r9(&mut worker, count);
    mov_rax(&mut worker, overlapped);
    worker.extend([0x48, 0x89, 0x44, 0x24, 0x20]); // mov [rsp+0x20], rax
    call_import(&mut worker, "ReadFile");
    mov_rcx(&mut worker, 0);
    call_import(&mut worker, "ExitThread");
    worker.push(0xF4);
    guest.memory.write_bytes(WORKER, &worker).unwrap();

    // The main thread creates the worker, waits for it, then examines the
    // overlapped operation whose initiating thread has exited.
    let mut main = vec![0x48, 0x83, 0xEC, 0x38];
    mov_rcx(&mut main, 0);
    mov_rdx(&mut main, 0);
    mov_r8(&mut main, WORKER);
    mov_r9(&mut main, 0);
    for offset in [0x20, 0x28] {
        main.extend([0x48, 0xC7, 0x44, 0x24, offset, 0, 0, 0, 0]); // mov qword [rsp+offset], 0
    }
    call_import(&mut main, "CreateThread");
    main.extend([0x48, 0x89, 0xC1]); // mov rcx, rax
    mov_rax(&mut main, thread_slot);
    main.extend([0x48, 0x89, 0x08]); // mov [rax], rcx
    load_handle(&mut main, thread_slot);
    mov_rdx(&mut main, u64::from(u32::MAX));
    call_import(&mut main, "WaitForSingleObject");
    load_handle(&mut main, server_slot);
    mov_rdx(&mut main, overlapped);
    mov_r8(&mut main, count);
    mov_r9(&mut main, 0);
    call_import(&mut main, "GetOverlappedResult");
    main.extend([0x48, 0x83, 0xC4, 0x38, 0xF4]);
    guest.memory.write_bytes(EXEC, &main).unwrap();

    let report = guest.scheduled_entry(EXEC, 1, 30_000);
    assert_eq!(report.main.get(Register::Rax), 0);
    assert_eq!(guest.error(), ERROR_OPERATION_ABORTED);
    assert_eq!(guest.u32_at(count), 0);
    assert_eq!(guest.u64_at(overlapped), STATUS_CANCELLED);
    assert_eq!(guest.u64_at(overlapped + 8), 0);

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn cancel_synchronous_io_wakes_a_blocked_pipe_read_as_aborted() {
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
    fn import_slot_address(symbol: &str) -> u64 {
        let index = IMPORTS
            .iter()
            .position(|(_, name)| *name == symbol)
            .unwrap();
        import_slot(IMPORTS, index)
    }
    fn call_import(code: &mut Vec<u8>, symbol: &str) {
        mov_rax(code, import_slot_address(symbol));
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
    fn zero_stack_qword(code: &mut Vec<u8>, offset: u8) {
        code.extend([0x48, 0xC7, 0x44, 0x24, offset, 0, 0, 0, 0]);
    }

    let server_slot = SCRATCH + 0x398;
    let thread_slot = SCRATCH + 0x3A0;
    let cancel_result = SCRATCH + 0x3A8;
    let read_result = SCRATCH + 0x3B0;
    let read_error = SCRATCH + 0x3B8;
    let count = SCRATCH + 0x180;
    let mut guest = Guest::new(IMPORTS, &[]);
    let name = wide(&mut guest, SCRATCH + 0x700, r"\\.\pipe\xenora-sync-cancel");
    let server = guest.call(
        "CreateNamedPipeW",
        &[name, PIPE_ACCESS_DUPLEX, 0, 1, 32, 32, 0, 0],
    );
    assert_ne!(server, u64::MAX);
    let client = guest.call("CreateFileW", &[name, 0xC000_0000, 0, 0, 3, 0, 0]);
    assert_ne!(client, u64::MAX);
    guest.memory.write_u64(server_slot, server).unwrap();

    const EXEC: u64 = 0x9_0000;
    const WORKER: u64 = EXEC + 0x200;
    guest
        .memory
        .map_region(EXEC, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
        .unwrap();

    // A synchronous pipe read with no data blocks inside ReadFile. Record the
    // result and GetLastError once cancellation lets that service return.
    let mut worker = vec![0x48, 0x83, 0xEC, 0x38]; // sub rsp, 0x38
    load_handle(&mut worker, server_slot);
    mov_rdx(&mut worker, BUFFER);
    mov_r8(&mut worker, 8);
    mov_r9(&mut worker, count);
    zero_stack_qword(&mut worker, 0x20);
    call_import(&mut worker, "ReadFile");
    store_rax(&mut worker, read_result);
    call_import(&mut worker, "GetLastError");
    store_rax(&mut worker, read_error);
    mov_rcx(&mut worker, 0);
    call_import(&mut worker, "ExitThread");
    worker.push(0xF4);
    guest.memory.write_bytes(WORKER, &worker).unwrap();

    // Let the worker reach ReadFile, cancel that synchronous operation and
    // wait for the worker to finish recording the outcome.
    let mut main = vec![0x48, 0x83, 0xEC, 0x38];
    mov_rcx(&mut main, 0);
    mov_rdx(&mut main, 0);
    mov_r8(&mut main, WORKER);
    mov_r9(&mut main, 0);
    zero_stack_qword(&mut main, 0x20);
    zero_stack_qword(&mut main, 0x28);
    call_import(&mut main, "CreateThread");
    store_rax(&mut main, thread_slot);
    mov_rcx(&mut main, 10);
    mov_rdx(&mut main, 0);
    call_import(&mut main, "SleepEx");
    load_handle(&mut main, thread_slot);
    call_import(&mut main, "CancelSynchronousIo");
    store_rax(&mut main, cancel_result);
    load_handle(&mut main, thread_slot);
    mov_rdx(&mut main, u64::from(u32::MAX));
    call_import(&mut main, "WaitForSingleObject");
    main.extend([0x48, 0x83, 0xC4, 0x38, 0xF4]);
    guest.memory.write_bytes(EXEC, &main).unwrap();

    let report = guest.scheduled_entry(EXEC, 1, 30_000);
    assert_eq!(report.main.get(Register::Rax), 0);
    assert_eq!(guest.u64_at(cancel_result), 1);
    assert_eq!(guest.u64_at(read_result), 0);
    assert_eq!(guest.u64_at(read_error), ERROR_OPERATION_ABORTED);
    assert_eq!(guest.u32_at(count), 0);

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}

#[test]
fn overlapped_transact_named_pipe_writes_then_completes_the_response() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let name = wide(
        &mut guest,
        SCRATCH + 0x700,
        r"\\.\pipe\xenora-async-transact",
    );
    let server = guest.call(
        "CreateNamedPipeW",
        &[
            name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            6,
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
    let mode = SCRATCH + 0x190;
    guest.memory.write_u32(mode, 2).unwrap();
    assert_eq!(
        guest.call("SetNamedPipeHandleState", &[client, mode, 0, 0]),
        1
    );

    // Queue the response before the transaction. The overlapped transaction
    // still passes through the two-phase pump: first the request becomes
    // visible to the server, then the response read completes the operation.
    guest.memory.write_bytes(BUFFER, b"pong").unwrap();
    assert_eq!(
        guest.call("WriteFile", &[server, BUFFER, 4, SCRATCH + 0x180, 0]),
        1
    );
    let input = SCRATCH + 0x320;
    let output = SCRATCH + 0x340;
    let overlapped = SCRATCH + 0x100;
    let count = SCRATCH + 0x180;
    zero_overlapped(&mut guest, overlapped);
    guest.memory.write_bytes(input, b"ping").unwrap();
    assert_eq!(
        guest.call(
            "TransactNamedPipe",
            &[client, input, 4, output, 4, 0, overlapped]
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_IO_PENDING);
    assert_eq!(guest.u64_at(overlapped), STATUS_PENDING);

    let report = guest.scheduled(
        "GetOverlappedResult",
        &[client, overlapped, count, 0],
        1,
        2_000,
    );
    assert_eq!(report.main.get(Register::Rax), 1);
    assert_eq!(guest.u32_at(count), 4);
    assert_eq!(guest.u64_at(overlapped), 0);
    assert_eq!(guest.u64_at(overlapped + 8), 4);
    let mut bytes = [0; 4];
    guest.memory.read_bytes(output, &mut bytes).unwrap();
    assert_eq!(&bytes, b"pong");

    // The first phase really wrote the request as one pipe message.
    assert_eq!(guest.call("ReadFile", &[server, BUFFER, 4, count, 0]), 1);
    assert_eq!(guest.u32_at(count), 4);
    guest.memory.read_bytes(BUFFER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"ping");

    assert_eq!(guest.call("CloseHandle", &[client]), 1);
    assert_eq!(guest.call("CloseHandle", &[server]), 1);
}
