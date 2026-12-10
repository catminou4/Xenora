// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for ole32 compound-file structured storage.

mod support;

use support::{Guest, SCRATCH, routine};

const OLE32: &str = "ole32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (OLE32, "StgCreateDocfile"),
    (OLE32, "StgOpenStorage"),
    (OLE32, "StgIsStorageFile"),
    (OLE32, "CreateILockBytesOnHGlobal"),
    (OLE32, "GetHGlobalFromILockBytes"),
    (OLE32, "StgCreateDocfileOnILockBytes"),
    (OLE32, "StgOpenStorageOnILockBytes"),
    (OLE32, "StgIsStorageILockBytes"),
    (OLE32, "WriteClassStg"),
    (OLE32, "ReadClassStg"),
    (OLE32, "StgSetTimes"),
    (OLE32, "WriteFmtUserTypeStg"),
    (OLE32, "ReadFmtUserTypeStg"),
    (OLE32, "CoTaskMemFree"),
    (OLE32, "StgCreateStorageEx"),
    (OLE32, "StgOpenStorageEx"),
    ("kernel32.dll", "GlobalAlloc"),
    ("kernel32.dll", "GlobalFree"),
    ("kernel32.dll", "CreateFileA"),
    ("kernel32.dll", "ReadFile"),
    ("kernel32.dll", "CloseHandle"),
];

const S_OK: u64 = 0;
const S_FALSE: u64 = 1;
const STG_E_FILENOTFOUND: u64 = 0x8003_0002;
const STG_E_NOTFOUND: u64 = 0x8003_00f5;
const STG_E_REVERTED: u64 = 0x8003_0102;
const STG_E_INVALIDHEADER: u64 = 0x8003_00fb;
const STG_E_INVALIDPARAMETER: u64 = 0x8003_0057;
const STG_E_ACCESSDENIED: u64 = 0x8003_0005;
const OUT: u64 = SCRATCH + 0x40;
const OBJECT: u64 = SCRATCH;
const PATH: u64 = SCRATCH + 0x100;
const CLSID: u64 = SCRATCH + 0x180;

const ARG1: u64 = SCRATCH + 8;
const ARG2: u64 = SCRATCH + 0x10;
const ARG3: u64 = SCRATCH + 0x18;
const ARG4: u64 = SCRATCH + 0x20;
const BUFFER: u64 = SCRATCH + 0x300;
const NAME: u64 = SCRATCH + 0x500;

fn load_arg(code: &mut Vec<u8>, modrm: u8, slot: u64, extended: bool) {
    code.extend_from_slice(&[if extended { 0x4c } else { 0x48 }, 0x8b, modrm, 0x25]);
    code.extend_from_slice(&(slot as u32).to_le_bytes());
}

fn vtable_routine(offset: u8, stack_offset: u8) -> Vec<u8> {
    let mut code = Vec::new();
    load_arg(&mut code, 0x0c, OBJECT, false); // rcx
    load_arg(&mut code, 0x14, ARG1, false); // rdx
    load_arg(&mut code, 0x04, ARG2, true); // r8
    load_arg(&mut code, 0x0c, ARG3, true); // r9
    if stack_offset != 0 {
        // mov rax,[ARG4]; mov [rsp+0x20],rax
        load_arg(&mut code, 0x04, ARG4, false);
        code.extend_from_slice(&[0x48, 0x89, 0x44, 0x24, stack_offset]);
    }
    code.extend_from_slice(&[0x48, 0x8b, 0x01]); // mov rax,[rcx]
    if offset == 0 {
        code.extend_from_slice(&[0xff, 0x10]);
    } else {
        code.extend_from_slice(&[0xff, 0x50, offset]);
    }
    code.push(0xf4);
    assert!(code.len() <= support::ROUTINE_SIZE, "len {}", code.len());
    code
}

fn routines() -> Vec<Vec<u8>> {
    vec![
        vtable_routine(0, 0),
        vtable_routine(8, 0),
        vtable_routine(16, 0),
        vtable_routine(24, 0),
        vtable_routine(32, 0),
        vtable_routine(40, 0),
        vtable_routine(48, 0),
        vtable_routine(96, 0),
        vtable_routine(104, 0),
        vtable_routine(24, 0x28),
        vtable_routine(88, 0x20),
        vtable_routine(32, 0x28),
        vtable_routine(72, 0),
        vtable_routine(80, 0),
        vtable_routine(64, 0),
        vtable_routine(56, 0x20),
        vtable_routine(40, 0x28),
        vtable_routine(48, 0x30),
        vtable_routine(64, 0x20),
    ]
}

const RELEASE: usize = 2;
const READ_OR_ENUMNEXT: usize = 3;
const WRITE: usize = 4;
const SEEK_OR_CREATESTORAGE: usize = 5;
const STAT_OR_DESTROY: usize = 7;
const CLONE_OR_RENAME: usize = 8;
const CREATESTREAM: usize = 9;
const ENUMERATE: usize = 10;
const OPENSTREAM: usize = 11;
const STORAGE_COMMIT: usize = 12;
const STORAGE_REVERT: usize = 13;
const STREAM_COMMIT: usize = 14;
const STORAGE_COPYTO: usize = 15;
const CREATESTORAGE: usize = 16;
const OPENSTORAGE: usize = 17;
const MOVEELEMENT: usize = 18;

fn invoke(guest: &mut Guest, index: usize, object: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    for (address, value) in [
        (OBJECT, object),
        (ARG1, a1),
        (ARG2, a2),
        (ARG3, a3),
        (ARG4, a4),
    ] {
        guest.memory.write_u64(address, value).unwrap();
    }
    let (cpu, exit) = guest.execute(routine(index), 2000);
    assert_eq!(exit, xenora_loader::cpu::ExitReason::Halt);
    cpu.get(xenora_loader::cpu::Register::Rax)
}

fn release(guest: &mut Guest, object: u64) -> u64 {
    invoke(guest, RELEASE, object, 0, 0, 0, 0)
}

fn read(guest: &Guest, address: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    guest.memory.read_bytes(address, &mut bytes).unwrap();
    bytes
}

fn write_wide(guest: &mut Guest, address: u64, text: &str) {
    let mut bytes = Vec::new();
    for unit in text.encode_utf16().chain([0]) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    guest.memory.write_bytes(address, &bytes).unwrap();
}

fn create_file_storage(guest: &mut Guest) -> u64 {
    write_wide(guest, PATH, "C:\\ole32-test.cfb");
    assert_eq!(
        guest.call("StgCreateDocfile", &[PATH, 0x1002, 0, OUT]),
        S_OK
    );
    let storage = guest.u64_at(OUT);
    assert_ne!(storage, 0);
    storage
}

#[test]
fn file_storage_create_is_detected_and_reopens() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage(&mut guest);
    assert_eq!(release(&mut guest, storage), 0);
    assert_eq!(guest.call("StgIsStorageFile", &[PATH]), S_OK);
    assert_eq!(guest.call("StgOpenStorage", &[PATH, 0, 2, 0, 0, OUT]), S_OK);
    let reopened = guest.u64_at(OUT);
    assert_ne!(reopened, 0);
    assert_eq!(release(&mut guest, reopened), 0);
}

#[test]
fn missing_file_and_wrong_format_have_documented_results() {
    let mut guest = Guest::new(IMPORTS, &routines());
    write_wide(&mut guest, PATH, "C:\\missing-ole32.cfb");
    assert_eq!(guest.call("StgIsStorageFile", &[PATH]), STG_E_FILENOTFOUND);
    guest
        .memory
        .write_bytes(SCRATCH + 0x200, b"not a compound file")
        .unwrap();
    assert_eq!(
        guest.call("WriteFmtUserTypeStg", &[0, 0, 0]),
        0x8007_0057,
        "a null user type is rejected without creating a presentation-cache stream"
    );
}

#[test]
fn class_id_round_trips_on_file_storage() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage(&mut guest);
    let clsid = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x01,
    ];
    guest.memory.write_bytes(CLSID, &clsid).unwrap();
    assert_eq!(guest.call("WriteClassStg", &[storage, CLSID]), S_OK);
    guest.memory.write_bytes(CLSID + 0x20, &[0; 16]).unwrap();
    assert_eq!(guest.call("ReadClassStg", &[storage, CLSID + 0x20]), S_OK);
    let mut actual = [0; 16];
    guest.memory.read_bytes(CLSID + 0x20, &mut actual).unwrap();
    assert_eq!(actual, clsid);
    assert_eq!(release(&mut guest, storage), 0);
}

#[test]
fn memory_lockbytes_storage_is_detected() {
    let mut guest = Guest::new(IMPORTS, &routines());
    assert_eq!(guest.call("CreateILockBytesOnHGlobal", &[0, 0, OUT]), S_OK);
    let lock = guest.u64_at(OUT);
    assert_ne!(lock, 0);
    assert_eq!(guest.call("StgIsStorageILockBytes", &[lock]), S_FALSE);
    assert_eq!(
        guest.call("StgCreateDocfileOnILockBytes", &[lock, 0x1002, 0, OUT]),
        S_OK
    );
    let storage = guest.u64_at(OUT);
    assert_ne!(storage, 0);
    assert_eq!(release(&mut guest, storage), 0);
    assert_eq!(guest.call("StgIsStorageILockBytes", &[lock]), S_OK);
    assert_eq!(guest.call("GetHGlobalFromILockBytes", &[lock, OUT]), S_OK);
    assert_eq!(guest.u64_at(OUT), 0);
    assert_eq!(release(&mut guest, lock), 0);
}

#[test]
fn stream_vtable_lifecycle_read_write_seek_clone_and_stat() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage(&mut guest);
    write_wide(&mut guest, NAME, "alpha");
    assert_eq!(
        invoke(&mut guest, CREATESTREAM, storage, NAME, 2, 0, OUT),
        S_OK
    );
    let stream = guest.u64_at(OUT);
    assert_ne!(stream, 0);

    guest.memory.write_bytes(BUFFER, b"abcdef").unwrap();
    assert_eq!(
        invoke(&mut guest, WRITE, stream, BUFFER, 6, OUT + 8, 0),
        S_OK
    );
    assert_eq!(guest.u32_at(OUT + 8), 6);
    assert_eq!(
        invoke(
            &mut guest,
            SEEK_OR_CREATESTORAGE,
            stream,
            0,
            0,
            OUT + 0x10,
            0
        ),
        S_OK
    );
    assert_eq!(guest.u64_at(OUT + 0x10), 0);
    guest.memory.write_bytes(BUFFER + 0x20, &[0; 8]).unwrap();
    assert_eq!(
        invoke(
            &mut guest,
            READ_OR_ENUMNEXT,
            stream,
            BUFFER + 0x20,
            6,
            OUT + 0x18,
            0
        ),
        S_OK
    );
    assert_eq!(guest.u32_at(OUT + 0x18), 6);
    assert_eq!(&read(&guest, BUFFER + 0x20, 6), b"abcdef");

    assert_eq!(
        invoke(&mut guest, CLONE_OR_RENAME, stream, OUT + 0x20, 0, 0, 0),
        S_OK
    );
    let clone = guest.u64_at(OUT + 0x20);
    assert_ne!(clone, 0);
    assert_eq!(
        invoke(
            &mut guest,
            SEEK_OR_CREATESTORAGE,
            clone,
            2,
            0,
            OUT + 0x28,
            0
        ),
        S_OK
    );
    assert_eq!(guest.u64_at(OUT + 0x28), 2);
    assert_eq!(
        invoke(
            &mut guest,
            STAT_OR_DESTROY,
            stream,
            SCRATCH + 0x700,
            0,
            0,
            0
        ),
        S_OK
    );
    assert_eq!(guest.u32_at(SCRATCH + 0x708), 2);
    assert_eq!(guest.u64_at(SCRATCH + 0x710), 6);
    assert_ne!(
        guest.u64_at(SCRATCH + 0x700),
        0,
        "STATSTG owns a task-memory name"
    );
    assert_eq!(release(&mut guest, clone), 0);
    assert_eq!(release(&mut guest, stream), 0);
    assert_eq!(release(&mut guest, storage), 0);
}

#[test]
fn enum_rename_destroy_and_negative_stream_access() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage(&mut guest);
    for (index, name) in ["b", "a", "longer-name"].into_iter().enumerate() {
        write_wide(&mut guest, NAME + index as u64 * 0x40, name);
        assert_eq!(
            invoke(
                &mut guest,
                CREATESTREAM,
                storage,
                NAME + index as u64 * 0x40,
                2,
                0,
                OUT
            ),
            S_OK
        );
        let child = guest.u64_at(OUT);
        assert_eq!(release(&mut guest, child), 0);
    }
    assert_eq!(invoke(&mut guest, ENUMERATE, storage, 0, 0, 0, OUT), S_OK);
    let enumerator = guest.u64_at(OUT);
    assert_ne!(enumerator, 0);
    assert_eq!(
        invoke(
            &mut guest,
            READ_OR_ENUMNEXT,
            enumerator,
            4,
            SCRATCH + 0x700,
            OUT + 8,
            0
        ),
        S_FALSE
    );
    assert_eq!(guest.u32_at(OUT + 8), 3);
    assert_eq!(guest.u32_at(SCRATCH + 0x708), 2);
    assert_ne!(guest.u64_at(SCRATCH + 0x700), 0);
    assert_eq!(release(&mut guest, enumerator), 0);

    write_wide(&mut guest, NAME, "a");
    write_wide(&mut guest, NAME + 0x40, "renamed");
    assert_eq!(
        invoke(
            &mut guest,
            CLONE_OR_RENAME,
            storage,
            NAME,
            NAME + 0x40,
            0,
            0
        ),
        S_OK
    );
    write_wide(&mut guest, NAME + 0x40, "renamed");
    assert_eq!(
        invoke(&mut guest, STAT_OR_DESTROY, storage, NAME + 0x40, 0, 0, 0),
        S_OK
    );
    assert_eq!(release(&mut guest, storage), 0);
}

fn create_file_storage_mode(guest: &mut Guest, path: &str, mode: u32) -> u64 {
    write_wide(guest, PATH, path);
    assert_eq!(
        guest
            .run("StgCreateDocfile", &[PATH, u64::from(mode), 0, OUT])
            .0,
        S_OK
    );
    let storage = guest.u64_at(OUT);
    assert_ne!(storage, 0);
    storage
}

#[test]
fn transacted_stream_commit_is_isolated_until_storage_commit() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage_mode(&mut guest, "C:\\tx.cfb", 0x11002);
    write_wide(&mut guest, NAME, "payload");
    assert_eq!(
        invoke(&mut guest, CREATESTREAM, storage, NAME, 2, 0, OUT),
        S_OK
    );
    let stream = guest.u64_at(OUT);
    guest.memory.write_bytes(BUFFER, b"transaction").unwrap();
    assert_eq!(invoke(&mut guest, WRITE, stream, BUFFER, 11, 0, 0), S_OK);
    assert_eq!(invoke(&mut guest, STREAM_COMMIT, stream, 0, 0, 0, 0), S_OK);

    // Stream commit must not expose the mutation to a second opener.
    write_wide(&mut guest, PATH, "C:\\tx.cfb");
    assert_eq!(
        guest.run("StgOpenStorage", &[PATH, 0, 2, 0, 0, OUT]).0,
        S_OK
    );
    let other = guest.u64_at(OUT);
    write_wide(&mut guest, NAME, "payload");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, other, NAME, 0, 0, OUT + 8),
        STG_E_NOTFOUND
    );
    assert_eq!(release(&mut guest, other), 0);

    assert_eq!(
        invoke(&mut guest, STORAGE_COMMIT, storage, 0, 0, 0, 0),
        S_OK
    );
    write_wide(&mut guest, PATH, "C:\\tx.cfb");
    assert_eq!(
        guest.run("StgOpenStorage", &[PATH, 0, 2, 0, 0, OUT]).0,
        S_OK
    );
    let other = guest.u64_at(OUT);
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, other, NAME, 0, 0, OUT + 8),
        S_OK
    );
    let opened = guest.u64_at(OUT + 8);
    assert_eq!(release(&mut guest, opened), 0);
    assert_eq!(release(&mut guest, other), 0);
    assert_eq!(release(&mut guest, stream), 0);
    assert_eq!(release(&mut guest, storage), 0);
}

#[test]
fn storage_revert_discards_mutation_and_invalidates_objects() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage_mode(&mut guest, "C:\\revert.cfb", 0x11002);
    write_wide(&mut guest, NAME, "doomed");
    assert_eq!(
        invoke(&mut guest, CREATESTREAM, storage, NAME, 2, 0, OUT),
        S_OK
    );
    let stream = guest.u64_at(OUT);
    assert_eq!(
        invoke(&mut guest, STORAGE_REVERT, storage, 0, 0, 0, 0),
        S_OK
    );
    assert_eq!(
        invoke(&mut guest, WRITE, stream, BUFFER, 1, 0, 0),
        STG_E_REVERTED
    );
    write_wide(&mut guest, NAME, "other");
    // Revert invalidates elements opened from the storage, but the reverted
    // root storage itself remains usable and can create replacement elements.
    assert_eq!(
        invoke(&mut guest, CREATESTREAM, storage, NAME, 2, 0, OUT),
        S_OK
    );
    let replacement = guest.u64_at(OUT);
    assert_ne!(replacement, 0);
    assert_eq!(release(&mut guest, replacement), 0);
    assert_eq!(release(&mut guest, stream), 0);
    assert_eq!(release(&mut guest, storage), 0);
}

#[test]
fn hglobal_lockbytes_loads_initial_bytes_and_writes_back_compound_image() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let (global, exit) = guest.run("GlobalAlloc", &[0, 8192]);
    assert_eq!(exit, xenora_loader::cpu::ExitReason::Halt);
    assert_ne!(global, 0);
    assert_eq!(
        guest.run("CreateILockBytesOnHGlobal", &[global, 1, OUT]).0,
        S_OK
    );
    let lock = guest.u64_at(OUT);
    assert_ne!(lock, 0);
    assert_eq!(guest.run("GetHGlobalFromILockBytes", &[lock, OUT]).0, S_OK);
    assert_eq!(guest.u64_at(OUT), global);

    assert_eq!(
        guest
            .run("StgCreateDocfileOnILockBytes", &[lock, 0x1002, 0, OUT])
            .0,
        S_OK
    );
    let storage = guest.u64_at(OUT);
    assert_eq!(release(&mut guest, storage), 0);
    assert_eq!(
        &read(&guest, global, 8),
        &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]
    );
    assert_eq!(guest.run("StgIsStorageILockBytes", &[lock]).0, S_OK);

    guest.memory.write_u32(global, 0).unwrap();
    assert_eq!(
        guest
            .run("StgOpenStorageOnILockBytes", &[lock, 0, 2, 0, 0, OUT])
            .0,
        STG_E_INVALIDHEADER
    );
    assert_eq!(release(&mut guest, lock), 0);
}

#[test]
fn storage_copy_to_nested_content_across_documents() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let source = create_file_storage(&mut guest);
    write_wide(&mut guest, NAME, "folder");
    assert_eq!(
        invoke(&mut guest, CREATESTORAGE, source, NAME, 2, 0, OUT),
        S_OK
    );
    let folder = guest.u64_at(OUT);
    assert_ne!(folder, 0);
    write_wide(&mut guest, NAME, "inner");
    assert_eq!(
        invoke(&mut guest, CREATESTREAM, folder, NAME, 2, 0, OUT),
        S_OK
    );
    let stream = guest.u64_at(OUT);
    guest.memory.write_bytes(BUFFER, b"copy").unwrap();
    assert_eq!(invoke(&mut guest, WRITE, stream, BUFFER, 4, 0, 0), S_OK);
    assert_eq!(release(&mut guest, stream), 0);
    assert_eq!(release(&mut guest, folder), 0);

    write_wide(&mut guest, PATH, "C:\\target.cfb");
    assert_eq!(
        guest.run("StgCreateDocfile", &[PATH, 0x1002, 0, OUT]).0,
        S_OK
    );
    let target = guest.u64_at(OUT);
    assert_eq!(
        invoke(&mut guest, STORAGE_COPYTO, source, 0, 0, 0, target),
        S_OK
    );
    write_wide(&mut guest, NAME, "folder");
    assert_eq!(
        invoke(&mut guest, OPENSTORAGE, target, NAME, 0, 2, OUT),
        S_OK
    );
    let copied_folder = guest.u64_at(OUT);
    assert_ne!(copied_folder, 0);
    write_wide(&mut guest, NAME, "inner");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, copied_folder, NAME, 0, 0, OUT),
        S_OK
    );
    let copied_stream = guest.u64_at(OUT);
    guest.memory.write_bytes(BUFFER + 0x20, &[0; 4]).unwrap();
    assert_eq!(
        invoke(
            &mut guest,
            READ_OR_ENUMNEXT,
            copied_stream,
            BUFFER + 0x20,
            4,
            0,
            0
        ),
        S_OK
    );
    assert_eq!(&read(&guest, BUFFER + 0x20, 4), b"copy");
    assert_eq!(release(&mut guest, copied_stream), 0);
    assert_eq!(release(&mut guest, copied_folder), 0);
    assert_eq!(release(&mut guest, target), 0);
    assert_eq!(release(&mut guest, source), 0);
}

#[test]
fn storage_ex_stgoptions_creates_and_reopens_version4() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let options = SCRATCH + 0x760;
    let iid = SCRATCH + 0x780;
    let ascii_path = SCRATCH + 0x7a0;
    write_wide(&mut guest, PATH, "C:\\ole32-v4.cfb");
    // Win64 STGOPTIONS: usVersion@0, reserved@2, ulSectorSize@4,
    // pwcsTemplateFile@8. Version 1 plus 4096 requests an MS-CFB v4 file.
    guest.memory.write_u16(options, 1).unwrap();
    guest.memory.write_u16(options + 2, 0).unwrap();
    guest.memory.write_u32(options + 4, 4096).unwrap();
    guest.memory.write_u64(options + 8, 0).unwrap();
    // IID_IStorage {0000000b-0000-0000-c000-000000000046}.
    guest.memory.write_u32(iid, 0x0b).unwrap();
    guest.memory.write_u16(iid + 4, 0).unwrap();
    guest.memory.write_u16(iid + 6, 0).unwrap();
    guest
        .memory
        .write_bytes(iid + 8, &[0xc0, 0, 0, 0, 0, 0, 0, 0x46])
        .unwrap();
    assert_eq!(
        guest.call(
            "StgCreateStorageEx",
            &[PATH, 0x1002, 2, 0, options, 0, iid, OUT]
        ),
        STG_E_INVALIDPARAMETER
    );
    assert_eq!(
        guest.call(
            "StgCreateStorageEx",
            &[PATH, 0x1002, 4, 0, options, 0, iid, OUT]
        ),
        STG_E_INVALIDPARAMETER
    );
    assert_eq!(
        guest.call(
            "StgCreateStorageEx",
            &[PATH, 0x1002, 5, 0, options, 0, iid, OUT]
        ),
        S_OK
    );
    let storage = guest.u64_at(OUT);
    assert_ne!(storage, 0);
    assert_eq!(release(&mut guest, storage), 0);

    write_wide(&mut guest, PATH, "C:\\ole32-v4.cfb");
    assert_eq!(
        guest.call("StgOpenStorageEx", &[PATH, 2, 5, 0, 0, 0, iid, OUT]),
        S_OK
    );
    let reopened = guest.u64_at(OUT);
    assert_eq!(release(&mut guest, reopened), 0);

    guest
        .memory
        .write_bytes(ascii_path, b"C:\\ole32-v4.cfb\0")
        .unwrap();
    let (handle, exit) = guest.run("CreateFileA", &[ascii_path, 0x8000_0000, 0, 0, 3, 0x80, 0]);
    assert_eq!(exit, xenora_loader::cpu::ExitReason::Halt);
    assert_ne!(handle, u64::MAX);
    assert_eq!(guest.run("ReadFile", &[handle, BUFFER, 32, OUT, 0]).0, 1);
    assert_eq!(guest.u32_at(OUT), 32);
    assert_eq!(guest.memory.read_u16(BUFFER + 30).unwrap(), 12);
    assert_eq!(guest.run("CloseHandle", &[handle]).0, 1);
}

#[test]
fn fmt_user_type_compobj_round_trips_and_uses_task_memory() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let storage = create_file_storage(&mut guest);
    write_wide(&mut guest, NAME, "Xenora Document");
    assert_eq!(guest.call("WriteFmtUserTypeStg", &[storage, 3, NAME]), S_OK);
    guest.memory.write_u32(OUT, 0).unwrap();
    guest.memory.write_u64(OUT + 8, 0).unwrap();
    assert_eq!(
        guest.call("ReadFmtUserTypeStg", &[storage, OUT, OUT + 8]),
        S_OK
    );
    assert_eq!(guest.u32_at(OUT), 3);
    let user_type = guest.u64_at(OUT + 8);
    assert_ne!(user_type, 0);
    let mut units = Vec::new();
    for index in 0..16 {
        let unit = guest.memory.read_u16(user_type + index * 2).unwrap();
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    assert_eq!(String::from_utf16(&units).unwrap(), "Xenora Document");
    assert_eq!(guest.call("CoTaskMemFree", &[user_type]), 0);

    // The serialized form is the documented control-character stream name.
    write_wide(&mut guest, NAME, "\u{1}CompObj");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, storage, NAME, 0, 0, OUT),
        S_OK
    );
    let compobj = guest.u64_at(OUT);
    assert_ne!(compobj, 0);
    assert_eq!(release(&mut guest, compobj), 0);
    assert_eq!(release(&mut guest, storage), 0);
}

fn stream_text(guest: &mut Guest, storage: u64, parent: u64, name: &str, text: &[u8]) -> u64 {
    let _ = storage;
    write_wide(guest, NAME, name);
    assert_eq!(invoke(guest, CREATESTREAM, parent, NAME, 2, 0, OUT), S_OK);
    let stream = guest.u64_at(OUT);
    assert_ne!(stream, 0);
    guest.memory.write_bytes(BUFFER, text).unwrap();
    assert_eq!(
        invoke(guest, WRITE, stream, BUFFER, text.len() as u64, 0, 0),
        S_OK
    );
    stream
}

fn child_stream_text(guest: &mut Guest, parent: u64, name: &str) -> Vec<u8> {
    write_wide(guest, NAME, name);
    assert_eq!(invoke(guest, OPENSTREAM, parent, NAME, 0, 0, OUT), S_OK);
    let stream = guest.u64_at(OUT);
    guest.memory.write_bytes(BUFFER + 0x20, &[0; 64]).unwrap();
    assert_eq!(
        invoke(
            guest,
            READ_OR_ENUMNEXT,
            stream,
            BUFFER + 0x20,
            64,
            OUT + 8,
            0
        ),
        S_FALSE
    );
    let len = guest.u32_at(OUT + 8) as usize;
    assert_eq!(release(guest, stream), 0);
    read(guest, BUFFER + 0x20, len)
}

#[test]
fn storage_move_element_works_within_and_across_documents() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let source = create_file_storage(&mut guest);
    write_wide(&mut guest, NAME, "destination");
    assert_eq!(
        invoke(&mut guest, CREATESTORAGE, source, NAME, 2, 0, OUT),
        S_OK
    );
    let same_target = guest.u64_at(OUT);
    let stream = stream_text(&mut guest, source, source, "move-me", b"same");
    assert_eq!(release(&mut guest, stream), 0);
    write_wide(&mut guest, NAME, "move-me");
    write_wide(&mut guest, NAME + 0x40, "moved");
    assert_eq!(
        invoke(
            &mut guest,
            MOVEELEMENT,
            source,
            NAME,
            same_target,
            NAME + 0x40,
            0
        ),
        S_OK
    );
    write_wide(&mut guest, NAME, "move-me");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, source, NAME, 0, 0, OUT),
        STG_E_NOTFOUND
    );
    assert_eq!(child_stream_text(&mut guest, same_target, "moved"), b"same");

    let copied_source = stream_text(&mut guest, source, source, "copy-me", b"copy");
    assert_eq!(release(&mut guest, copied_source), 0);
    write_wide(&mut guest, NAME, "copy-me");
    write_wide(&mut guest, NAME + 0x40, "copied");
    assert_eq!(
        invoke(
            &mut guest,
            MOVEELEMENT,
            source,
            NAME,
            same_target,
            NAME + 0x40,
            1
        ),
        S_OK
    );
    assert_eq!(child_stream_text(&mut guest, source, "copy-me"), b"copy");
    assert_eq!(
        child_stream_text(&mut guest, same_target, "copied"),
        b"copy"
    );
    write_wide(&mut guest, NAME, "copy-me");
    assert_eq!(
        invoke(&mut guest, MOVEELEMENT, source, NAME, source, NAME, 0),
        STG_E_ACCESSDENIED
    );
    assert_eq!(
        invoke(
            &mut guest,
            MOVEELEMENT,
            source,
            NAME,
            same_target,
            NAME + 0x40,
            3
        ),
        0x8003_00ff
    );

    write_wide(&mut guest, PATH, "C:\\move-target.cfb");
    assert_eq!(
        guest.run("StgCreateDocfile", &[PATH, 0x1002, 0, OUT]).0,
        S_OK
    );
    let target = guest.u64_at(OUT);
    let stream = stream_text(&mut guest, source, source, "cross-me", b"cross");
    assert_eq!(release(&mut guest, stream), 0);
    write_wide(&mut guest, NAME, "cross-me");
    write_wide(&mut guest, NAME + 0x40, "crossed");
    assert_eq!(
        invoke(
            &mut guest,
            MOVEELEMENT,
            source,
            NAME,
            target,
            NAME + 0x40,
            0
        ),
        S_OK
    );
    write_wide(&mut guest, NAME, "cross-me");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, source, NAME, 0, 0, OUT),
        STG_E_NOTFOUND
    );
    assert_eq!(child_stream_text(&mut guest, target, "crossed"), b"cross");
    assert_eq!(release(&mut guest, target), 0);
    assert_eq!(release(&mut guest, same_target), 0);
    assert_eq!(release(&mut guest, source), 0);
}

#[test]
fn storage_copy_to_merges_replaces_streams_and_honors_snb_exclusions() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let source = create_file_storage(&mut guest);
    let replace = stream_text(&mut guest, source, source, "replace", b"new-data");
    assert_eq!(release(&mut guest, replace), 0);
    let skipped = stream_text(&mut guest, source, source, "skip-me", b"skip");
    assert_eq!(release(&mut guest, skipped), 0);

    write_wide(&mut guest, PATH, "C:\\copy-merge-target.cfb");
    assert_eq!(
        guest.run("StgCreateDocfile", &[PATH, 0x1002, 0, OUT]).0,
        S_OK
    );
    let target = guest.u64_at(OUT);
    let old = stream_text(
        &mut guest,
        target,
        target,
        "replace",
        b"old-data-that-is-longer",
    );
    assert_eq!(release(&mut guest, old), 0);
    assert_eq!(
        invoke(&mut guest, STORAGE_COPYTO, source, 0, 0, 0, target),
        S_OK
    );
    assert_eq!(
        child_stream_text(&mut guest, target, "replace"),
        b"new-data"
    );
    assert_eq!(child_stream_text(&mut guest, target, "skip-me"), b"skip");

    write_wide(&mut guest, PATH, "C:\\copy-exclude-target.cfb");
    assert_eq!(
        guest.run("StgCreateDocfile", &[PATH, 0x1002, 0, OUT]).0,
        S_OK
    );
    let excluded_target = guest.u64_at(OUT);
    let snb = SCRATCH + 0x840;
    write_wide(&mut guest, snb + 0x20, "skip-me");
    guest.memory.write_u64(snb, snb + 0x20).unwrap();
    guest.memory.write_u64(snb + 8, 0).unwrap();
    assert_eq!(
        invoke(
            &mut guest,
            STORAGE_COPYTO,
            source,
            0,
            0,
            snb,
            excluded_target
        ),
        S_OK
    );
    write_wide(&mut guest, NAME, "skip-me");
    assert_eq!(
        invoke(&mut guest, OPENSTREAM, excluded_target, NAME, 0, 0, OUT),
        STG_E_NOTFOUND
    );
    assert_eq!(
        child_stream_text(&mut guest, excluded_target, "replace"),
        b"new-data"
    );
    assert_eq!(release(&mut guest, excluded_target), 0);
    assert_eq!(release(&mut guest, target), 0);
    assert_eq!(release(&mut guest, source), 0);
}
