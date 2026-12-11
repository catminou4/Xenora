// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded ole32 structured storage over clean-room `xenora-cfb` images.
//!
//! The implementation is process-local and synchronous. File-backed documents
//! live only on the synthetic `C:` drive; memory-backed documents live behind
//! the bounded ILockBytes object supplied by the guest. Distributed locking,
//! COM/RPC marshaling and multi-process sharing are outside the model.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::{GuestMemory, MemoryError, PROCESS_HEAP};
use crate::runtime::{OutPtr, ServiceContext};
use std::collections::BTreeMap;
use std::sync::Arc;
use xenora_cfb::{CompoundFile, NodeId, ObjectType, Version};

type Outcome<T> = Result<T, ExitReason>;
fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000eu32 as i32;
const STG_E_INVALIDFUNCTION: i32 = 0x8003_0001u32 as i32;
const STG_E_FILENOTFOUND: i32 = 0x8003_0002u32 as i32;
const STG_E_ACCESSDENIED: i32 = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: i32 = 0x8003_0009u32 as i32;
const STG_E_WRITEFAULT: i32 = 0x8003_001du32 as i32;
const STG_E_READFAULT: i32 = 0x8003_001eu32 as i32;
const STG_E_FILEALREADYEXISTS: i32 = 0x8003_0050u32 as i32;
const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
const STG_E_INVALIDHEADER: i32 = 0x8003_00fbu32 as i32;
const STG_E_INVALIDNAME: i32 = 0x8003_00fcu32 as i32;
const STG_E_INVALIDFLAG: i32 = 0x8003_00ffu32 as i32;
const STG_E_REVERTED: i32 = 0x8003_0102u32 as i32;
const STG_E_NOTFOUND: i32 = 0x8003_00f5u32 as i32;

const STGM_READ: u32 = 0;
const STGM_READWRITE: u32 = 2;
const STGM_CREATE: u32 = 0x1000;
const STGM_TRANSACTED: u32 = 0x0001_0000;
const STGFMT_STORAGE: u32 = 0;
const STGFMT_DOCFILE: u32 = 5;
const STGFMT_ANY: u32 = 4;
const MODULE: &str = "xenora_ole32_objects.dll";

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    out[0] = a[0];
    out[1] = a[1];
    out[2] = a[2];
    out[3] = a[3];
    out[4] = b[0];
    out[5] = b[1];
    out[6] = c[0];
    out[7] = c[1];
    let mut i = 0;
    while i < 8 {
        out[8 + i] = d4[i];
        i += 1;
    }
    out
}
const IID_UNKNOWN: [u8; 16] = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_LOCKBYTES: [u8; 16] = guid(0x0a, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_STORAGE: [u8; 16] = guid(0x0b, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_STREAM: [u8; 16] = guid(0x0c, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ENUMSTATSTG: [u8; 16] = guid(0x0d, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

#[derive(Clone)]
enum Backing {
    File { path: String },
    LockBytes { object: u64 },
}

struct Document {
    file: CompoundFile,
    committed: Option<CompoundFile>,
    backing: Backing,
    transacted: bool,
    dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Storage,
    Stream,
    LockBytes,
    EnumStat,
}

#[derive(Clone)]
enum Data {
    Storage {
        document: usize,
        node: NodeId,
        writable: bool,
        reverted: bool,
    },
    Stream {
        document: usize,
        node: NodeId,
        position: u64,
        writable: bool,
        reverted: bool,
    },
    LockBytes {
        bytes: Vec<u8>,
        hglobal: u64,
        delete_on_release: bool,
        locks: Vec<(u64, u64)>,
    },
    EnumStat {
        document: usize,
        parent: NodeId,
        items: Vec<NodeId>,
        index: usize,
    },
}

struct Object {
    kind: Kind,
    references: u32,
    data: Data,
}

#[derive(Default)]
pub(crate) struct OleStorage {
    methods: Option<BTreeMap<&'static str, u64>>,
    heap: Option<u64>,
    objects: BTreeMap<u64, Object>,
    documents: BTreeMap<usize, Document>,
    next_document: usize,
}

fn ole_state(state: &ServicesState) -> std::sync::MutexGuard<'_, OleStorage> {
    state.ole_storage.lock().expect("ole32 storage state")
}

fn object_kind_supported(kind: Kind, iid: &[u8; 16]) -> bool {
    *iid == IID_UNKNOWN
        || match kind {
            Kind::Storage => *iid == IID_STORAGE,
            Kind::Stream => *iid == IID_STREAM,
            Kind::LockBytes => *iid == IID_LOCKBYTES,
            Kind::EnumStat => *iid == IID_ENUMSTATSTG,
        }
}

fn allocate_object(
    services: &ServicesState,
    memory: &mut GuestMemory,
    kind: Kind,
    data: Data,
) -> Outcome<u64> {
    let mut ext = ole_state(services);
    allocate_object_locked(&mut ext, memory, kind, data)
}

fn object(ext: &mut OleStorage, address: u64) -> Result<&mut Object, ExitReason> {
    ext.objects
        .get_mut(&address)
        .ok_or(ExitReason::IllegalInstruction(0xfe))
}

fn read_guid(memory: &GuestMemory, address: u64) -> Result<[u8; 16], ExitReason> {
    let mut g = [0; 16];
    memory.read_bytes(address, &mut g).map_err(fault)?;
    Ok(g)
}

fn query_interface(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome<u64> {
    if args.rdx == 0 || args.r8 == 0 {
        return Ok(E_POINTER as u32 as u64);
    }
    memory.write_u64(args.r8, 0).map_err(fault)?;
    let iid = read_guid(memory, args.rdx)?;
    let mut ext = ole_state(state);
    let obj = object(&mut ext, args.rcx)?;
    if !object_kind_supported(obj.kind, &iid) {
        return Ok(E_NOINTERFACE as u32 as u64);
    }
    obj.references = obj
        .references
        .checked_add(1)
        .ok_or(ExitReason::IllegalInstruction(0xfe))?;
    memory.write_u64(args.r8, args.rcx).map_err(fault)?;
    Ok(0)
}

fn stat_name(state: &ServicesState, memory: &mut GuestMemory, name: &str) -> Outcome<u64> {
    let Some(heap) = super::com::task_heap(state, memory) else {
        return Ok(0);
    };
    let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let bytes = units.len() * 2;
    let Ok(address) = memory.map_heap_allocation(heap, bytes) else {
        return Ok(0);
    };
    let mut raw = Vec::with_capacity(bytes);
    for unit in units {
        raw.extend_from_slice(&unit.to_le_bytes())
    }
    memory.write_bytes(address, &raw).map_err(fault)?;
    Ok(address)
}

fn write_stat(
    state: &ServicesState,
    memory: &mut GuestMemory,
    stat: xenora_cfb::Stat,
    mode: u32,
    out: u64,
    flags: u32,
) -> Outcome<()> {
    if out == 0 {
        return Err(ExitReason::IllegalInstruction(0xfe));
    }
    let name = if flags & 1 != 0 {
        0
    } else {
        stat_name(state, memory, &stat.name)?
    };
    let mut raw = [0; 80];
    raw[..8].copy_from_slice(&name.to_le_bytes());
    raw[8..12].copy_from_slice(
        &(match stat.object_type {
            ObjectType::Storage => 1u32,
            ObjectType::Stream => 2u32,
        })
        .to_le_bytes(),
    );
    raw[16..24].copy_from_slice(&stat.size.to_le_bytes());
    raw[24..40].copy_from_slice(&stat.clsid);
    raw[40..44].copy_from_slice(&stat.state_bits.to_le_bytes());
    raw[48..56].copy_from_slice(&stat.creation_time.to_le_bytes());
    raw[56..64].copy_from_slice(&stat.modified_time.to_le_bytes());
    raw[64..72].copy_from_slice(&stat.modified_time.to_le_bytes());
    raw[72..76].copy_from_slice(&mode.to_le_bytes());
    memory.write_bytes(out, &raw).map_err(fault)
}

fn wide_string(
    memory: &GuestMemory,
    address: u64,
    max: usize,
) -> Result<Option<String>, ExitReason> {
    if address == 0 {
        return Ok(None);
    }
    let mut units = Vec::new();
    for index in 0..max {
        let mut b = [0; 2];
        memory
            .read_bytes(address + 2 * index as u64, &mut b)
            .map_err(fault)?;
        let unit = u16::from_le_bytes(b);
        if unit == 0 {
            return String::from_utf16(&units)
                .map(Some)
                .map_err(|_| ExitReason::IllegalInstruction(0xfe));
        }
        units.push(unit);
    }
    Ok(None)
}

fn normalize_path(path: &str) -> Option<String> {
    // The synthetic drive stores canonical lowercase keys relative to the
    // root of C:. Keeping the drive prefix here would create a parallel
    // namespace invisible to kernel32 file handles.
    let mut path = path.replace('/', "\\").to_ascii_lowercase();
    if let Some(rest) = path.strip_prefix("\\\\?\\") {
        path = rest.to_string();
    }
    if let Some(rest) = path.strip_prefix("c:\\") {
        path = rest.to_owned();
    }
    path = path.trim_start_matches('\\').to_owned();
    if path.is_empty()
        || path.len() > 240
        || path.split('\\').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with([' ', '.'])
                || part
                    .chars()
                    .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
        })
    {
        None
    } else {
        Some(path)
    }
}

fn read_drive_file(state: &ServicesState, path: &str) -> Option<Vec<u8>> {
    state
        .objects
        .lock()
        .expect("guest object state")
        .drive_file_bytes(path)
}

fn write_drive_file(state: &ServicesState, path: &str, bytes: &[u8]) -> bool {
    state
        .objects
        .lock()
        .expect("guest object state")
        .replace_cfb_file(path, bytes, true)
        .is_ok()
}

fn cfb_error(err: xenora_cfb::Error) -> i32 {
    use xenora_cfb::Error::*;
    match err {
        InvalidSignature | InvalidHeader(_) => STG_E_INVALIDHEADER,
        InvalidName => STG_E_INVALIDNAME,
        NotFound => STG_E_NOTFOUND,
        AlreadyExists => STG_E_FILEALREADYEXISTS,
        TooLarge => E_OUTOFMEMORY,
        Truncated => STG_E_INVALIDHEADER,
        InvalidSectorChain | InvalidDirectory(_) => STG_E_READFAULT,
        NotStorage | NotStream | Unsupported(_) => STG_E_INVALIDFUNCTION,
    }
}

fn invalid_handle() -> i32 {
    0x8003_0006u32 as i32
}

fn persist_document(
    services: &ServicesState,
    ext: &mut OleStorage,
    id: usize,
    memory: Option<&mut GuestMemory>,
) -> i32 {
    let Some(document) = ext.documents.get(&id) else {
        return invalid_handle();
    };
    let bytes = match document.file.serialize() {
        Ok(bytes) => bytes,
        Err(_) => return STG_E_WRITEFAULT,
    };
    let backing = document.backing.clone();
    let ok = match &backing {
        Backing::File { path } => write_drive_file(services, path, &bytes),
        Backing::LockBytes { object } => {
            let hglobal = if let Some(target) = ext.objects.get_mut(object)
                && let Data::LockBytes {
                    bytes: target,
                    hglobal,
                    ..
                } = &mut target.data
            {
                *target = bytes.clone();
                *hglobal
            } else {
                return STG_E_WRITEFAULT;
            };
            if hglobal == 0 {
                true
            } else {
                let Some(memory) = memory else {
                    return STG_E_WRITEFAULT;
                };
                let Some(capacity) = memory.heap_allocation_size(PROCESS_HEAP, hglobal) else {
                    return STG_E_WRITEFAULT;
                };
                if bytes.len() > capacity
                    && memory
                        .resize_heap_allocation(PROCESS_HEAP, hglobal, bytes.len(), false)
                        .is_err()
                {
                    return STG_E_WRITEFAULT;
                }
                memory.write_bytes(hglobal, &bytes).is_ok()
            }
        }
    };
    if ok {
        if let Some(document) = ext.documents.get_mut(&id) {
            document.dirty = false;
        }
        S_OK
    } else {
        STG_E_WRITEFAULT
    }
}

fn persist_if_direct(
    services: &ServicesState,
    ext: &mut OleStorage,
    id: usize,
    memory: Option<&mut GuestMemory>,
) -> i32 {
    if ext
        .documents
        .get(&id)
        .is_some_and(|document| document.transacted)
    {
        S_OK
    } else {
        persist_document(services, ext, id, memory)
    }
}

fn open_or_create_file_document(
    services: &ServicesState,
    path: &str,
    mode: u32,
    version: Version,
    create: bool,
) -> Result<(usize, bool), i32> {
    let access = mode & 3;
    if access > STGM_READWRITE {
        return Err(STG_E_INVALIDPARAMETER);
    }
    let writable = access != STGM_READ;
    if create && !writable {
        return Err(STG_E_ACCESSDENIED);
    }
    let existing = read_drive_file(services, path);
    let (file, dirty) = match (existing, create) {
        (Some(bytes), false) => (CompoundFile::parse(&bytes).map_err(cfb_error)?, false),
        (Some(_), true) if mode & STGM_CREATE == 0 => return Err(STG_E_FILEALREADYEXISTS),
        (Some(_), true) => (CompoundFile::new(version), true),
        (None, true) => (CompoundFile::new(version), true),
        (None, false) => return Err(STG_E_FILENOTFOUND),
    };
    let mut ext = ole_state(services);
    if ext.documents.len() >= 128 {
        return Err(E_OUTOFMEMORY);
    }
    ext.next_document = ext.next_document.checked_add(1).ok_or(E_OUTOFMEMORY)?;
    let id = ext.next_document;
    let committed = (mode & STGM_TRANSACTED != 0).then(|| file.clone());
    ext.documents.insert(
        id,
        Document {
            file,
            committed,
            backing: Backing::File {
                path: path.to_string(),
            },
            transacted: mode & STGM_TRANSACTED != 0,
            dirty,
        },
    );
    if dirty {
        let hr = persist_document(services, &mut ext, id, None);
        if hr != S_OK {
            ext.documents.remove(&id);
            return Err(hr);
        }
    }
    Ok((id, writable))
}

fn make_storage(
    services: &ServicesState,
    memory: &mut GuestMemory,
    document: usize,
    node: NodeId,
    writable: bool,
) -> Outcome<u64> {
    allocate_object(
        services,
        memory,
        Kind::Storage,
        Data::Storage {
            document,
            node,
            writable,
            reverted: false,
        },
    )
}

fn open_storage_root(
    services: &ServicesState,
    memory: &mut GuestMemory,
    document: usize,
    writable: bool,
    out: u64,
) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_POINTER);
    }
    memory.write_u64(out, 0).map_err(fault)?;
    let address = make_storage(services, memory, document, 0, writable)?;
    if address == 0 {
        return Ok(E_OUTOFMEMORY);
    }
    memory.write_u64(out, address).map_err(fault)?;
    Ok(S_OK)
}

pub(crate) fn stg_create_docfile(
    context: &mut ServiceContext<'_>,
    path_ptr: u64,
    mode: u32,
    _reserved: u32,
    out: u64,
) -> Outcome<i32> {
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_INVALIDNAME);
    };
    match open_or_create_file_document(context.state, &path, mode, Version::V3, true) {
        Ok((document, writable)) => {
            open_storage_root(context.state, context.memory, document, writable, out)
        }
        Err(error) => Ok(error),
    }
}

pub(crate) fn stg_open_storage(
    context: &mut ServiceContext<'_>,
    path_ptr: u64,
    _priority: u64,
    mode: u32,
    _snb: u64,
    _reserved: u32,
    out: u64,
) -> Outcome<i32> {
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_INVALIDNAME);
    };
    match open_or_create_file_document(context.state, &path, mode, Version::V3, false) {
        Ok((document, writable)) => {
            open_storage_root(context.state, context.memory, document, writable, out)
        }
        Err(error) => Ok(error),
    }
}

#[expect(clippy::too_many_arguments)]
pub(crate) fn stg_create_storage_ex(
    context: &mut ServiceContext<'_>,
    path_ptr: u64,
    mode: u32,
    format: u32,
    _attrs: u32,
    options: u64,
    _security: u64,
    riid: u64,
    out: u64,
) -> Outcome<i32> {
    if riid == 0 || read_guid(context.memory, riid)? != IID_STORAGE {
        return Ok(E_NOINTERFACE);
    }
    if !matches!(format, STGFMT_STORAGE | STGFMT_DOCFILE) {
        return Ok(STG_E_INVALIDPARAMETER);
    }
    let mut version = Version::V3;
    if options != 0 {
        let mut raw = [0; 8];
        context
            .memory
            .read_bytes(options, &mut raw)
            .map_err(fault)?;
        let struct_version = u16::from_le_bytes([raw[0], raw[1]]);
        let reserved = u16::from_le_bytes([raw[2], raw[3]]);
        let sector_size = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        if struct_version == 0 || struct_version > 2 || reserved != 0 {
            return Ok(STG_E_INVALIDPARAMETER);
        }
        version = match sector_size {
            512 => Version::V3,
            4096 => Version::V4,
            _ => return Ok(STG_E_INVALIDPARAMETER),
        };
    }
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_INVALIDNAME);
    };
    match open_or_create_file_document(context.state, &path, mode, version, true) {
        Ok((document, writable)) => {
            open_storage_root(context.state, context.memory, document, writable, out)
        }
        Err(error) => Ok(error),
    }
}

#[expect(clippy::too_many_arguments)]
pub(crate) fn stg_open_storage_ex(
    context: &mut ServiceContext<'_>,
    path_ptr: u64,
    mode: u32,
    format: u32,
    _attrs: u32,
    _options: u64,
    _security: u64,
    riid: u64,
    out: u64,
) -> Outcome<i32> {
    if riid == 0 || read_guid(context.memory, riid)? != IID_STORAGE {
        return Ok(E_NOINTERFACE);
    }
    if !matches!(format, STGFMT_STORAGE | STGFMT_DOCFILE | STGFMT_ANY) {
        return Ok(STG_E_INVALIDPARAMETER);
    }
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_INVALIDNAME);
    };
    match open_or_create_file_document(context.state, &path, mode, Version::V3, false) {
        Ok((document, writable)) => {
            open_storage_root(context.state, context.memory, document, writable, out)
        }
        Err(error) => Ok(error),
    }
}

pub(crate) fn stg_is_storage_file(context: &mut ServiceContext<'_>, path_ptr: u64) -> Outcome<i32> {
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_FILENOTFOUND);
    };
    let Some(bytes) = read_drive_file(context.state, &path) else {
        return Ok(STG_E_FILENOTFOUND);
    };
    Ok(if CompoundFile::parse(&bytes).is_ok() {
        S_OK
    } else {
        S_FALSE
    })
}

pub(crate) fn create_ilockbytes_on_hglobal(
    context: &mut ServiceContext<'_>,
    global: u64,
    delete_on_release: bool,
    out: u64,
) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_POINTER);
    }
    context.memory.write_u64(out, 0).map_err(fault)?;
    let mut initial = Vec::new();
    if global != 0 {
        let Some(size) = context.memory.heap_allocation_size(PROCESS_HEAP, global) else {
            return Ok(E_INVALIDARG);
        };
        if size > 64 * 1024 * 1024 {
            return Ok(E_OUTOFMEMORY);
        }
        initial.resize(size, 0);
        context
            .memory
            .read_bytes(global, &mut initial)
            .map_err(fault)?;
    }
    let address = allocate_object(
        context.state,
        context.memory,
        Kind::LockBytes,
        Data::LockBytes {
            bytes: initial,
            hglobal: global,
            delete_on_release,
            locks: Vec::new(),
        },
    )?;
    if address == 0 {
        return Ok(E_OUTOFMEMORY);
    }
    context.memory.write_u64(out, address).map_err(fault)?;
    Ok(S_OK)
}

pub(crate) fn get_hglobal_from_ilockbytes(
    context: &mut ServiceContext<'_>,
    lock: u64,
    out: u64,
) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_POINTER);
    }
    context.memory.write_u64(out, 0).map_err(fault)?;
    let hglobal = {
        let mut ext = ole_state(context.state);
        let obj = object(&mut ext, lock)?;
        let Data::LockBytes { hglobal, .. } = obj.data else {
            return Ok(E_INVALIDARG);
        };
        hglobal
    };
    context.memory.write_u64(out, hglobal).map_err(fault)?;
    Ok(S_OK)
}

fn refresh_lockbytes(
    services: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
) -> Option<Vec<u8>> {
    let (hglobal, mut bytes) = {
        let mut ext = ole_state(services);
        let obj = ext.objects.get_mut(&address)?;
        let Data::LockBytes { bytes, hglobal, .. } = &mut obj.data else {
            return None;
        };
        (*hglobal, bytes.clone())
    };
    if hglobal != 0 {
        let size = memory.heap_allocation_size(PROCESS_HEAP, hglobal)?;
        if size > 64 * 1024 * 1024 {
            return None;
        }
        bytes = vec![0; size];
        memory.read_bytes(hglobal, &mut bytes).ok()?;
        let mut ext = ole_state(services);
        let obj = ext.objects.get_mut(&address)?;
        if let Data::LockBytes { bytes: target, .. } = &mut obj.data {
            *target = bytes.clone();
        }
    }
    Some(bytes)
}

fn create_on_lockbytes(
    services: &ServicesState,
    memory: &mut GuestMemory,
    lock: u64,
    mode: u32,
    create: bool,
    out: u64,
) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_POINTER);
    }
    memory.write_u64(out, 0).map_err(fault)?;
    let access = mode & 3;
    if access > STGM_READWRITE {
        return Ok(STG_E_INVALIDPARAMETER);
    }
    let writable = access != STGM_READ;
    if create && !writable {
        return Ok(STG_E_ACCESSDENIED);
    }
    let Some(existing) = refresh_lockbytes(services, memory, lock) else {
        return Ok(E_INVALIDARG);
    };
    let file = if create && (mode & STGM_CREATE != 0 || existing.is_empty()) {
        CompoundFile::new(Version::V3)
    } else {
        match CompoundFile::parse(&existing) {
            Ok(file) => file,
            Err(error) => return Ok(cfb_error(error)),
        }
    };
    let id = {
        let mut ext = ole_state(services);
        if ext.documents.len() >= 128 {
            return Ok(E_OUTOFMEMORY);
        }
        ext.next_document = ext
            .next_document
            .checked_add(1)
            .ok_or(ExitReason::IllegalInstruction(0xfe))?;
        let id = ext.next_document;
        let committed = (mode & STGM_TRANSACTED != 0).then(|| file.clone());
        ext.documents.insert(
            id,
            Document {
                file,
                committed,
                backing: Backing::LockBytes { object: lock },
                transacted: mode & STGM_TRANSACTED != 0,
                dirty: create,
            },
        );
        id
    };
    if create {
        let mut ext = ole_state(services);
        let hr = persist_document(services, &mut ext, id, Some(memory));
        if hr != S_OK {
            ext.documents.remove(&id);
            return Ok(hr);
        }
    }
    open_storage_root(services, memory, id, writable, out)
}

pub(crate) fn stg_create_docfile_on_ilockbytes(
    context: &mut ServiceContext<'_>,
    lock: u64,
    mode: u32,
    _reserved: u32,
    out: u64,
) -> Outcome<i32> {
    create_on_lockbytes(context.state, context.memory, lock, mode, true, out)
}

pub(crate) fn stg_open_storage_on_ilockbytes(
    context: &mut ServiceContext<'_>,
    lock: u64,
    _priority: u64,
    mode: u32,
    _snb: u64,
    _reserved: u32,
    out: u64,
) -> Outcome<i32> {
    create_on_lockbytes(context.state, context.memory, lock, mode, false, out)
}

pub(crate) fn stg_is_storage_ilockbytes(
    context: &mut ServiceContext<'_>,
    lock: u64,
) -> Outcome<i32> {
    let Some(bytes) = refresh_lockbytes(context.state, context.memory, lock) else {
        return Ok(E_INVALIDARG);
    };
    Ok(if CompoundFile::parse(&bytes).is_ok() {
        S_OK
    } else {
        S_FALSE
    })
}

pub(crate) fn write_class_stg(
    context: &mut ServiceContext<'_>,
    storage: u64,
    clsid: u64,
) -> Outcome<i32> {
    if clsid == 0 {
        return Ok(E_POINTER);
    }
    let guid = read_guid(context.memory, clsid)?;
    let mut ext = ole_state(context.state);
    let obj = object(&mut ext, storage)?;
    let Data::Storage {
        document,
        node,
        writable,
        reverted,
    } = obj.data
    else {
        return Ok(E_INVALIDARG);
    };
    if reverted {
        return Ok(STG_E_REVERTED);
    }
    if !writable {
        return Ok(STG_E_ACCESSDENIED);
    }
    let Some(doc) = ext.documents.get_mut(&document) else {
        return Ok(invalid_handle());
    };
    if doc.file.set_class(node, guid).is_err() {
        return Ok(STG_E_INVALIDFUNCTION);
    }
    doc.dirty = true;
    Ok(persist_if_direct(
        context.state,
        &mut ext,
        document,
        Some(context.memory),
    ))
}

pub(crate) fn read_class_stg(
    context: &mut ServiceContext<'_>,
    storage: u64,
    out: OutPtr<16>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let clsid = {
        let mut ext = ole_state(context.state);
        let obj = object(&mut ext, storage)?;
        let Data::Storage { document, node, .. } = obj.data else {
            return Ok(E_INVALIDARG);
        };
        let Some(doc) = ext.documents.get(&document) else {
            return Ok(invalid_handle());
        };
        match doc.file.stat(node) {
            Ok(stat) => stat.clsid,
            Err(_) => return Ok(STG_E_INVALIDFUNCTION),
        }
    };
    out.store(context.memory, clsid).map_err(fault)?;
    Ok(S_OK)
}

fn push_len_ansi(out: &mut Vec<u8>, text: &str) {
    if text.is_empty() {
        out.extend_from_slice(&0u32.to_le_bytes());
        return;
    }
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| {
            if c.is_ascii() && c != '\0' {
                c as u8
            } else {
                b'?'
            }
        })
        .chain([0])
        .collect();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&bytes);
}

fn push_clip_format(out: &mut Vec<u8>, format: u32) {
    if format == 0 {
        out.extend_from_slice(&0u32.to_le_bytes());
    } else {
        out.extend_from_slice(&0xffff_fffeu32.to_le_bytes());
        out.extend_from_slice(&format.to_le_bytes());
    }
}

fn push_len_unicode(out: &mut Vec<u8>, text: &str) {
    if text.is_empty() {
        out.extend_from_slice(&0u32.to_le_bytes());
        return;
    }
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    out.extend_from_slice(&((units.len() * 2) as u32).to_le_bytes());
    for unit in units {
        out.extend_from_slice(&unit.to_le_bytes());
    }
}

fn compobj_bytes(format: u32, user_type: &str) -> Vec<u8> {
    let mut out = vec![0; 28];
    push_len_ansi(&mut out, user_type);
    push_clip_format(&mut out, format);
    out.extend_from_slice(&0u32.to_le_bytes()); // Reserved1, empty.
    out.extend_from_slice(&0x71b2_39f4u32.to_le_bytes());
    push_len_unicode(&mut out, user_type);
    push_clip_format(&mut out, format);
    out.extend_from_slice(&0u32.to_le_bytes()); // Reserved2, empty.
    out
}

fn read_u32_bytes(bytes: &[u8], position: &mut usize) -> Option<u32> {
    let end = position.checked_add(4)?;
    let value = u32::from_le_bytes(bytes.get(*position..end)?.try_into().ok()?);
    *position = end;
    Some(value)
}

fn parse_len_unicode(bytes: &[u8], position: &mut usize) -> Option<String> {
    let byte_len = read_u32_bytes(bytes, position)? as usize;
    if byte_len == 0 {
        return Some(String::new());
    }
    if byte_len > 64 * 1024 || !byte_len.is_multiple_of(2) {
        return None;
    }
    let raw = bytes.get(*position..*position + byte_len)?;
    *position += byte_len;
    if byte_len < 2 || raw[byte_len - 2..] != [0, 0] {
        return None;
    }
    let units: Vec<u16> = raw[..byte_len - 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).ok()
}

fn parse_clip_format(bytes: &[u8], position: &mut usize) -> Option<u32> {
    let marker = read_u32_bytes(bytes, position)?;
    match marker {
        0 => Some(0),
        0xffff_fffe | 0xffff_ffff => read_u32_bytes(bytes, position),
        length if length <= 0x190 => {
            // Registered clipboard formats are string names. They are outside
            // the numeric CLIPFORMAT round trip implemented here; skip them so
            // a foreign but valid CompObj stream remains parseable.
            *position = position.checked_add(length as usize)?;
            Some(0)
        }
        _ => None,
    }
}

fn parse_compobj(bytes: &[u8]) -> Option<(u32, String)> {
    if bytes.len() < 28 + 4 {
        return None;
    }
    let mut position = 28;
    // Skip the ANSI user display string; Unicode is authoritative when the
    // documented marker is present.
    let ansi_len = read_u32_bytes(bytes, &mut position)? as usize;
    if ansi_len > 64 * 1024 {
        return None;
    }
    position = position.checked_add(ansi_len)?;
    if position > bytes.len() {
        return None;
    }
    let ansi_format = parse_clip_format(bytes, &mut position)?;
    if position > bytes.len() {
        return None;
    }
    let reserved_len = read_u32_bytes(bytes, &mut position)? as usize;
    if reserved_len <= 0x28 {
        position = position.checked_add(reserved_len)?;
    }
    if position + 4 > bytes.len() {
        return None;
    }
    if read_u32_bytes(bytes, &mut position)? != 0x71b2_39f4 {
        return Some((ansi_format, String::new()));
    }
    let user_type = parse_len_unicode(bytes, &mut position)?;
    let format = parse_clip_format(bytes, &mut position)?;
    Some((format, user_type))
}

pub(crate) fn write_fmt_user_type_stg(
    context: &mut ServiceContext<'_>,
    storage: u64,
    format: u32,
    user_type_ptr: u64,
) -> Outcome<i32> {
    let Some(user_type) = wide_string(context.memory, user_type_ptr, 1024)? else {
        return Ok(E_INVALIDARG);
    };
    if format > u16::MAX as u32 {
        return Ok(E_INVALIDARG);
    }
    let mut ext = ole_state(context.state);
    let obj = object(&mut ext, storage)?;
    let Data::Storage {
        document,
        node,
        writable,
        reverted,
    } = obj.data
    else {
        return Ok(E_INVALIDARG);
    };
    if reverted {
        return Ok(STG_E_REVERTED);
    }
    if !writable {
        return Ok(STG_E_ACCESSDENIED);
    }
    let bytes = compobj_bytes(format, &user_type);
    let Some(doc) = ext.documents.get_mut(&document) else {
        return Ok(invalid_handle());
    };
    let result = match doc.file.child(node, "\u{1}CompObj").ok().flatten() {
        Some(stream) => doc.file.replace_stream(stream, &bytes),
        None => doc
            .file
            .create_stream(node, "\u{1}CompObj")
            .and_then(|stream| doc.file.replace_stream(stream, &bytes)),
    };
    match result {
        Ok(()) => {
            doc.dirty = true;
            Ok(persist_if_direct(
                context.state,
                &mut ext,
                document,
                Some(context.memory),
            ))
        }
        Err(error) => Ok(cfb_error(error)),
    }
}

pub(crate) fn read_fmt_user_type_stg(
    context: &mut ServiceContext<'_>,
    storage: u64,
    format_out: u64,
    user_type_out: u64,
) -> Outcome<i32> {
    let bytes = {
        let mut ext = ole_state(context.state);
        let obj = object(&mut ext, storage)?;
        let Data::Storage {
            document,
            node,
            reverted,
            ..
        } = obj.data
        else {
            return Ok(E_INVALIDARG);
        };
        if reverted {
            return Ok(STG_E_REVERTED);
        }
        let Some(doc) = ext.documents.get(&document) else {
            return Ok(invalid_handle());
        };
        let Some(stream) = doc.file.child(node, "\u{1}CompObj").ok().flatten() else {
            return Ok(STG_E_NOTFOUND);
        };
        let size = match doc.file.stream_size(stream) {
            Ok(size) if size <= 1024 * 1024 => size as usize,
            _ => return Ok(STG_E_READFAULT),
        };
        let mut bytes = vec![0; size];
        if doc.file.read_stream(stream, 0, &mut bytes).unwrap_or(0) != size {
            return Ok(STG_E_READFAULT);
        }
        bytes
    };
    let Some((format, user_type)) = parse_compobj(&bytes) else {
        return Ok(STG_E_READFAULT);
    };
    if format_out != 0 {
        context
            .memory
            .write_u32(format_out, format)
            .map_err(fault)?;
    }
    if user_type_out != 0 {
        context.memory.write_u64(user_type_out, 0).map_err(fault)?;
        let address = stat_name(context.state, context.memory, &user_type)?;
        if address == 0 {
            return Ok(E_OUTOFMEMORY);
        }
        context
            .memory
            .write_u64(user_type_out, address)
            .map_err(fault)?;
    }
    Ok(S_OK)
}

pub(crate) fn stg_set_times(
    context: &mut ServiceContext<'_>,
    path_ptr: u64,
    ctime: u64,
    atime: u64,
    mtime: u64,
) -> Outcome<i32> {
    let Some(raw) = wide_string(context.memory, path_ptr, 1024)? else {
        return Ok(STG_E_INVALIDNAME);
    };
    let Some(path) = normalize_path(&raw) else {
        return Ok(STG_E_INVALIDNAME);
    };
    fn read_time(memory: &GuestMemory, address: u64) -> Result<u64, ExitReason> {
        if address == 0 {
            return Ok(0);
        }
        let mut bytes = [0; 8];
        memory.read_bytes(address, &mut bytes).map_err(fault)?;
        Ok(u64::from_le_bytes(bytes))
    }
    let times = [
        read_time(context.memory, ctime)?,
        read_time(context.memory, atime)?,
        read_time(context.memory, mtime)?,
    ];
    let mut objects = context.state.objects.lock().expect("guest object state");
    let Some(entry) = objects.file_times.get_mut(&path) else {
        return Ok(STG_E_FILENOTFOUND);
    };
    *entry = times;
    Ok(S_OK)
}

fn mark_subtree_reverted(
    ext: &mut OleStorage,
    document: usize,
    root: NodeId,
    before_revert: &CompoundFile,
) {
    for object in ext.objects.values_mut() {
        let (object_document, object_node, reverted) = match &mut object.data {
            Data::Storage {
                document: id,
                node,
                reverted,
                ..
            }
            | Data::Stream {
                document: id,
                node,
                reverted,
                ..
            } => (id, *node, reverted),
            _ => continue,
        };
        // IStorage::Revert invalidates elements opened from the reverted
        // storage, but not the storage object on which Revert was called.
        if *object_document == document
            && object_node != root
            && before_revert.is_at_or_below(root, object_node)
        {
            *reverted = true;
        }
    }
}

fn data_document(data: &Data) -> Option<usize> {
    match data {
        Data::Storage { document, .. }
        | Data::Stream { document, .. }
        | Data::EnumStat { document, .. } => Some(*document),
        Data::LockBytes { .. } => None,
    }
}

fn release_object(
    services: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
) -> Outcome<u32> {
    let mut ext = ole_state(services);
    let Some(object) = ext.objects.get_mut(&address) else {
        return Err(ExitReason::IllegalInstruction(0xfe));
    };
    object.references = object.references.saturating_sub(1);
    let references = object.references;
    if references != 0 {
        return Ok(references);
    }
    let data = ext.objects.remove(&address).map(|object| object.data);
    if let Some(heap) = ext.heap {
        memory.release_heap_allocation(heap, address);
    }
    if let Some(Data::LockBytes {
        hglobal,
        delete_on_release: true,
        ..
    }) = data.as_ref()
        && *hglobal != 0
    {
        memory.release_heap_allocation(PROCESS_HEAP, *hglobal);
    }
    if let Some(document) = data.as_ref().and_then(data_document)
        && !ext
            .objects
            .values()
            .any(|object| data_document(&object.data) == Some(document))
    {
        if ext
            .documents
            .get(&document)
            .is_some_and(|doc| doc.dirty && !doc.transacted)
        {
            let _ = persist_document(services, &mut ext, document, Some(memory));
        }
        ext.documents.remove(&document);
    }
    Ok(0)
}

#[expect(clippy::too_many_arguments)]
fn child_open_result(
    services: &ServicesState,
    memory: &mut GuestMemory,
    ext: &mut OleStorage,
    document: usize,
    node: NodeId,
    name: &str,
    create: bool,
    stream: bool,
    writable: bool,
    out: u64,
) -> Outcome<i32> {
    let Some(doc) = ext.documents.get_mut(&document) else {
        return Ok(invalid_handle());
    };
    let result = if create {
        if stream {
            doc.file.create_stream(node, name)
        } else {
            doc.file.create_storage(node, name)
        }
    } else {
        match doc.file.child(node, name) {
            Ok(Some(child)) => Ok(child),
            Ok(None) => Err(xenora_cfb::Error::NotFound),
            Err(error) => Err(error),
        }
    };
    let child = match result {
        Ok(child) => child,
        Err(error) => return Ok(cfb_error(error)),
    };
    let stat = match doc.file.stat(child) {
        Ok(stat) => stat,
        Err(_) => return Ok(STG_E_INVALIDFUNCTION),
    };
    if (stream && stat.object_type != ObjectType::Stream)
        || (!stream && stat.object_type != ObjectType::Storage)
    {
        return Ok(STG_E_INVALIDFUNCTION);
    }
    let data = if stream {
        Data::Stream {
            document,
            node: child,
            position: 0,
            writable,
            reverted: false,
        }
    } else {
        Data::Storage {
            document,
            node: child,
            writable,
            reverted: false,
        }
    };
    let kind = if stream { Kind::Stream } else { Kind::Storage };
    if create {
        doc.dirty = true;
    }
    let address = allocate_object_locked(ext, memory, kind, data)?;
    if address == 0 {
        return Ok(E_OUTOFMEMORY);
    }
    memory.write_u64(out, address).map_err(fault)?;
    Ok(if create {
        persist_if_direct(services, ext, document, Some(memory))
    } else {
        S_OK
    })
}

fn allocate_object_locked(
    ext: &mut OleStorage,
    memory: &mut GuestMemory,
    kind: Kind,
    data: Data,
) -> Outcome<u64> {
    let Some(methods) = ext.methods.clone() else {
        return Ok(0);
    };
    let heap = match ext.heap.filter(|heap| memory.has_heap(*heap)) {
        Some(heap) => heap,
        None => {
            let Some(heap) = memory.create_private_heap(0) else {
                return Ok(0);
            };
            ext.heap = Some(heap);
            heap
        }
    };
    let slots = match kind {
        Kind::Storage => 18,
        Kind::Stream => 14,
        Kind::LockBytes => 10,
        Kind::EnumStat => 7,
    };
    let bytes = 8 + slots * 8;
    let Ok(address) = memory.map_heap_allocation(heap, bytes) else {
        return Ok(0);
    };
    let mut image = vec![0; bytes];
    image[..8].copy_from_slice(&(address + 8).to_le_bytes());
    let method = |name: &str| *methods.get(name).unwrap_or(&0);
    let entries: Vec<u64> = match kind {
        Kind::Storage => vec![
            method("QueryInterface"),
            method("AddRef"),
            method("Release"),
            method("StorageCreateStream"),
            method("StorageOpenStream"),
            method("StorageCreateStorage"),
            method("StorageOpenStorage"),
            method("StorageCopyTo"),
            method("StorageMoveElementTo"),
            method("StorageCommit"),
            method("StorageRevert"),
            method("StorageEnumElements"),
            method("StorageDestroyElement"),
            method("StorageRenameElement"),
            method("StorageSetElementTimes"),
            method("StorageSetClass"),
            method("StorageSetStateBits"),
            method("StorageStat"),
        ],
        Kind::Stream => vec![
            method("QueryInterface"),
            method("AddRef"),
            method("Release"),
            method("StreamRead"),
            method("StreamWrite"),
            method("StreamSeek"),
            method("StreamSetSize"),
            method("StreamCopyTo"),
            method("StreamCommit"),
            method("StreamRevert"),
            method("StreamLockRegion"),
            method("StreamUnlockRegion"),
            method("StreamStat"),
            method("StreamClone"),
        ],
        Kind::LockBytes => vec![
            method("QueryInterface"),
            method("AddRef"),
            method("Release"),
            method("LockReadAt"),
            method("LockWriteAt"),
            method("LockFlush"),
            method("LockSetSize"),
            method("LockRegion"),
            method("LockUnlockRegion"),
            method("LockStat"),
        ],
        Kind::EnumStat => vec![
            method("QueryInterface"),
            method("AddRef"),
            method("Release"),
            method("EnumNext"),
            method("EnumSkip"),
            method("EnumReset"),
            method("EnumClone"),
        ],
    };
    for (index, entry) in entries.iter().enumerate() {
        image[8 + index * 8..16 + index * 8].copy_from_slice(&entry.to_le_bytes());
    }
    if let Err(error) = memory.write_bytes(address, &image) {
        memory.release_heap_allocation(heap, address);
        return Err(fault(error));
    }
    ext.objects.insert(
        address,
        Object {
            kind,
            references: 1,
            data,
        },
    );
    Ok(address)
}

fn mirror_lockbytes_hglobal(memory: &mut GuestMemory, hglobal: u64, bytes: &[u8]) -> bool {
    if hglobal == 0 {
        return true;
    }
    let Some(capacity) = memory.heap_allocation_size(PROCESS_HEAP, hglobal) else {
        return false;
    };
    if bytes.len() > capacity
        && memory
            .resize_heap_allocation(PROCESS_HEAP, hglobal, bytes.len(), false)
            .is_err()
    {
        return false;
    }
    memory.write_bytes(hglobal, bytes).is_ok()
}

fn object_stat(ext: &OleStorage, data: &Data) -> Result<(xenora_cfb::Stat, usize), i32> {
    match data {
        Data::Storage { document, node, .. } | Data::Stream { document, node, .. } => {
            let Some(doc) = ext.documents.get(document) else {
                return Err(invalid_handle());
            };
            doc.file
                .stat(*node)
                .map(|stat| (stat, *document))
                .map_err(|_| STG_E_INVALIDFUNCTION)
        }
        Data::LockBytes { bytes, .. } => Ok((
            xenora_cfb::Stat {
                name: String::new(),
                object_type: ObjectType::Stream,
                size: bytes.len() as u64,
                clsid: [0; 16],
                state_bits: 0,
                creation_time: 0,
                modified_time: 0,
            },
            usize::MAX,
        )),
        Data::EnumStat { .. } => Err(E_INVALIDARG),
    }
}

fn copy_subtree(
    source: &CompoundFile,
    source_node: NodeId,
    target: &mut CompoundFile,
    target_parent: NodeId,
    target_name: &str,
    merge: bool,
) -> Result<(), xenora_cfb::Error> {
    let stat = source.stat(source_node)?;
    let existing = target.child(target_parent, target_name)?;
    let created = match stat.object_type {
        ObjectType::Storage => match existing {
            Some(id) if merge && target.stat(id)?.object_type == ObjectType::Storage => id,
            Some(_) if merge => return Err(xenora_cfb::Error::NotStorage),
            Some(_) => return Err(xenora_cfb::Error::AlreadyExists),
            None => target.create_storage(target_parent, target_name)?,
        },
        ObjectType::Stream => match existing {
            Some(id) if merge && target.stat(id)?.object_type == ObjectType::Stream => id,
            Some(_) if merge => return Err(xenora_cfb::Error::NotStream),
            Some(_) => return Err(xenora_cfb::Error::AlreadyExists),
            None => target.create_stream(target_parent, target_name)?,
        },
    };
    target.set_class(created, stat.clsid)?;
    target.set_times(created, stat.creation_time, stat.modified_time)?;
    target.set_state_bits(created, stat.state_bits)?;
    if stat.object_type == ObjectType::Stream {
        target.set_stream_size(created, 0)?;
        let mut position = 0u64;
        let mut chunk = vec![0u8; 64 * 1024];
        while position < stat.size {
            let wanted = ((stat.size - position).min(chunk.len() as u64)) as usize;
            let got = source.read_stream(source_node, position, &mut chunk[..wanted])?;
            if got == 0 {
                return Err(xenora_cfb::Error::InvalidSectorChain);
            }
            target.write_stream(created, position, &chunk[..got])?;
            position += got as u64;
        }
    } else {
        for child in source.children(source_node)? {
            let child_name = source.stat(child)?.name;
            copy_subtree(source, child, target, created, &child_name, merge)?;
        }
    }
    Ok(())
}

fn read_snb(memory: &GuestMemory, snb: u64) -> Outcome<Vec<String>> {
    let mut names = Vec::new();
    if snb == 0 {
        return Ok(names);
    }
    for index in 0..64u64 {
        let pointer = memory.read_u64(snb + index * 8).map_err(fault)?;
        if pointer == 0 {
            return Ok(names);
        }
        let Some(name) = wide_string(memory, pointer, 64)? else {
            return Ok(Vec::new());
        };
        names.push(name);
    }
    Ok(Vec::new())
}

fn method_impl(
    services: &Arc<ServicesState>,
    name: &'static str,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome<u64> {
    let hr: Outcome<i32> = (|| {
        match name {
            "QueryInterface" => {
                return query_interface(services, args, memory).map(|value| value as i32);
            }
            "AddRef" => {
                let mut ext = ole_state(services);
                let obj = object(&mut ext, args.rcx)?;
                obj.references = obj
                    .references
                    .checked_add(1)
                    .ok_or(ExitReason::IllegalInstruction(0xfe))?;
                return Ok(obj.references as i32);
            }
            "Release" => {
                return release_object(services, memory, args.rcx).map(|value| value as i32);
            }
            _ => {}
        }
        let mut ext = ole_state(services);
        let data = object(&mut ext, args.rcx)?.data.clone();
        let value: i32 = match name {
            "StorageCreateStream"
            | "StorageOpenStream"
            | "StorageCreateStorage"
            | "StorageOpenStorage" => {
                let Data::Storage {
                    document,
                    node,
                    writable: parent_writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                let create = name.starts_with("StorageCreate");
                let stream = name.ends_with("Stream");
                let mode = if name == "StorageOpenStream" {
                    args.r9 as u32
                } else {
                    args.r8 as u32
                };
                let out_index = if name == "StorageOpenStorage" { 6 } else { 5 };
                let out = args
                    .get(out_index, memory)
                    .map_err(ExitReason::MemoryFault)?;
                if out == 0 {
                    return Ok(E_POINTER);
                }
                memory.write_u64(out, 0).map_err(fault)?;
                if create && !parent_writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                if mode & 3 > STGM_READWRITE {
                    return Ok(STG_E_INVALIDPARAMETER);
                }
                let Some(text) = wide_string(memory, args.rdx, 64)? else {
                    return Ok(STG_E_INVALIDNAME);
                };
                let writable = parent_writable && mode & 3 != STGM_READ;
                child_open_result(
                    services, memory, &mut ext, document, node, &text, create, stream, writable,
                    out,
                )?
            }
            "StorageCommit" => {
                let Data::Storage { document, .. } = data else {
                    return Ok(E_INVALIDARG);
                };
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                if doc.transacted {
                    doc.committed = Some(doc.file.clone());
                }
                persist_document(services, &mut ext, document, Some(memory))
            }
            "StorageRevert" => {
                let Data::Storage { document, node, .. } = data else {
                    return Ok(E_INVALIDARG);
                };
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                if let Some(base) = doc.committed.clone() {
                    let before_revert = doc.file.clone();
                    doc.file = base;
                    doc.dirty = false;
                    mark_subtree_reverted(&mut ext, document, node, &before_revert);
                }
                S_OK
            }
            "StorageDestroyElement" | "StorageRenameElement" => {
                let Data::Storage {
                    document,
                    node,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(old) = wide_string(memory, args.rdx, 64)? else {
                    return Ok(STG_E_INVALIDNAME);
                };
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                let result = if name.ends_with("RenameElement") {
                    let Some(new) = wide_string(memory, args.r8, 64)? else {
                        return Ok(STG_E_INVALIDNAME);
                    };
                    doc.file.rename(node, &old, &new)
                } else {
                    doc.file.destroy(node, &old)
                };
                match result {
                    Ok(()) => {
                        doc.dirty = true;
                        persist_if_direct(services, &mut ext, document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StorageEnumElements" => {
                let Data::Storage { document, node, .. } = data else {
                    return Ok(E_INVALIDARG);
                };
                let out = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                if out == 0 {
                    return Ok(E_POINTER);
                }
                memory.write_u64(out, 0).map_err(fault)?;
                let Some(doc) = ext.documents.get(&document) else {
                    return Ok(invalid_handle());
                };
                let items = doc.file.children(node).unwrap_or_default();
                let address = allocate_object_locked(
                    &mut ext,
                    memory,
                    Kind::EnumStat,
                    Data::EnumStat {
                        document,
                        parent: node,
                        items,
                        index: 0,
                    },
                )?;
                if address == 0 {
                    return Ok(E_OUTOFMEMORY);
                }
                memory.write_u64(out, address).map_err(fault)?;
                S_OK
            }
            "StorageCopyTo" => {
                let Data::Storage {
                    document,
                    node,
                    reverted,
                    ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                let target_pointer = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                let Some(target) = ext
                    .objects
                    .get(&target_pointer)
                    .map(|object| object.data.clone())
                else {
                    return Ok(STG_E_INVALIDPOINTER);
                };
                let Data::Storage {
                    document: target_document,
                    node: target_node,
                    writable: target_writable,
                    reverted: target_reverted,
                } = target
                else {
                    return Ok(STG_E_INVALIDPOINTER);
                };
                if target_reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !target_writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let mut copy_streams = true;
                let mut copy_storages = true;
                if args.r8 != 0 {
                    let count = args.rdx as usize;
                    if count > 16 {
                        return Ok(STG_E_INVALIDPARAMETER);
                    }
                    if count == 0 {
                        copy_streams = false;
                        copy_storages = false;
                    } else {
                        for index in 0..count {
                            let iid = read_guid(memory, args.r8 + index as u64 * 16)?;
                            if iid == IID_STORAGE {
                                copy_storages = false;
                            } else if iid == IID_STREAM {
                                copy_streams = false;
                            }
                        }
                    }
                }
                let excluded = if copy_storages {
                    read_snb(memory, args.r9)?
                } else {
                    Vec::new()
                };
                let Some(source_doc) = ext.documents.get(&document) else {
                    return Ok(invalid_handle());
                };
                let source_image = source_doc.file.clone();
                if target_document == document && source_image.is_at_or_below(node, target_node) {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let source_stat = match source_image.stat(node) {
                    Ok(stat) => stat,
                    Err(_) => return Ok(STG_E_INVALIDFUNCTION),
                };
                let children = match source_image.children(node) {
                    Ok(children) => children,
                    Err(_) => return Ok(STG_E_INVALIDFUNCTION),
                };
                let Some(target_doc) = ext.documents.get_mut(&target_document) else {
                    return Ok(invalid_handle());
                };
                let mut working = target_doc.file.clone();
                let result = (|| {
                    working.set_class(target_node, source_stat.clsid)?;
                    working.set_state_bits(target_node, source_stat.state_bits)?;
                    working.set_times(
                        target_node,
                        source_stat.creation_time,
                        source_stat.modified_time,
                    )?;
                    for child in children {
                        let stat = source_image.stat(child)?;
                        if excluded.contains(&stat.name) {
                            continue;
                        }
                        match stat.object_type {
                            ObjectType::Stream if !copy_streams => continue,
                            ObjectType::Storage if !copy_storages => continue,
                            _ => {}
                        }
                        copy_subtree(
                            &source_image,
                            child,
                            &mut working,
                            target_node,
                            &stat.name,
                            true,
                        )?;
                    }
                    Ok(())
                })();
                match result {
                    Ok(()) => {
                        target_doc.file = working;
                        target_doc.dirty = true;
                        persist_if_direct(services, &mut ext, target_document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StorageMoveElementTo" => {
                let Data::Storage {
                    document,
                    node,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(element) = wide_string(memory, args.rdx, 64)? else {
                    return Ok(STG_E_INVALIDNAME);
                };
                let Some(new_name) = wide_string(memory, args.r9, 64)? else {
                    return Ok(STG_E_INVALIDNAME);
                };
                let flags = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                if flags == 2 {
                    return Ok(E_NOTIMPL);
                }
                if flags > 2 {
                    return Ok(STG_E_INVALIDFLAG);
                }
                let copy_only = flags == 1;
                let target_object = args.r8;
                let Some(target) = ext
                    .objects
                    .get(&target_object)
                    .map(|object| object.data.clone())
                else {
                    return Ok(E_INVALIDARG);
                };
                let Data::Storage {
                    document: target_document,
                    node: target_node,
                    writable: target_writable,
                    reverted: target_reverted,
                } = target
                else {
                    return Ok(E_INVALIDARG);
                };
                if target_reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !target_writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(source_doc) = ext.documents.get(&document) else {
                    return Ok(invalid_handle());
                };
                let source_image = source_doc.file.clone();
                let Some(child) = source_image.child(node, &element).ok().flatten() else {
                    return Ok(STG_E_NOTFOUND);
                };
                if target_document == document && source_image.is_at_or_below(child, target_node) {
                    return Ok(STG_E_ACCESSDENIED);
                }
                if target_document == document
                    && node == target_node
                    && source_image.child(target_node, &new_name).ok().flatten() == Some(child)
                {
                    return Ok(STG_E_ACCESSDENIED);
                }

                if target_document == document {
                    let Some(doc) = ext.documents.get_mut(&document) else {
                        return Ok(invalid_handle());
                    };
                    let mut working = doc.file.clone();
                    let result = (|| {
                        if working.child(target_node, &new_name)?.is_some() {
                            return Err(xenora_cfb::Error::AlreadyExists);
                        }
                        working.copy_element(child, target_node, &new_name)?;
                        if copy_only {
                            Ok(())
                        } else {
                            working.destroy_id(child)
                        }
                    })();
                    match result {
                        Ok(()) => {
                            doc.file = working;
                            doc.dirty = true;
                            persist_if_direct(services, &mut ext, document, Some(memory))
                        }
                        Err(error) => cfb_error(error),
                    }
                } else {
                    let Some(target_doc) = ext.documents.get(&target_document) else {
                        return Ok(invalid_handle());
                    };
                    let mut source_working = source_image.clone();
                    let mut target_working = target_doc.file.clone();
                    let result = (|| {
                        if target_working.child(target_node, &new_name)?.is_some() {
                            return Err(xenora_cfb::Error::AlreadyExists);
                        }
                        copy_subtree(
                            &source_image,
                            child,
                            &mut target_working,
                            target_node,
                            &new_name,
                            false,
                        )?;
                        if copy_only {
                            Ok(())
                        } else {
                            source_working.destroy_id(child)
                        }
                    })();
                    match result {
                        Ok(()) => {
                            if !copy_only && let Some(source_doc) = ext.documents.get_mut(&document)
                            {
                                source_doc.file = source_working;
                                source_doc.dirty = true;
                            }
                            if let Some(target_doc) = ext.documents.get_mut(&target_document) {
                                target_doc.file = target_working;
                                target_doc.dirty = true;
                            }
                            let source_hr =
                                persist_if_direct(services, &mut ext, document, Some(memory));
                            if source_hr != S_OK {
                                source_hr
                            } else {
                                persist_if_direct(services, &mut ext, target_document, Some(memory))
                            }
                        }
                        Err(error) => cfb_error(error),
                    }
                }
            }
            "StorageSetElementTimes" => {
                let Data::Storage {
                    document,
                    node,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(element) = wide_string(memory, args.rdx, 64)? else {
                    return Ok(STG_E_INVALIDNAME);
                };
                let read_time = |address: u64| -> Outcome<u64> {
                    if address == 0 {
                        return Ok(0);
                    }
                    let mut bytes = [0; 8];
                    memory.read_bytes(address, &mut bytes).map_err(fault)?;
                    Ok(u64::from_le_bytes(bytes))
                };
                let ctime = read_time(args.r8)?;
                let atime = read_time(args.r9)?;
                let mtime = read_time(args.get(4, memory).map_err(ExitReason::MemoryFault)?)?;
                let _ = atime;
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                let Some(child) = doc.file.child(node, &element).ok().flatten() else {
                    return Ok(STG_E_NOTFOUND);
                };
                match doc.file.set_times(child, ctime, mtime) {
                    Ok(()) => {
                        doc.dirty = true;
                        persist_if_direct(services, &mut ext, document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StorageSetClass" => {
                let Data::Storage {
                    document,
                    node,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let clsid = read_guid(memory, args.rdx)?;
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                match doc.file.set_class(node, clsid) {
                    Ok(()) => {
                        doc.dirty = true;
                        persist_if_direct(services, &mut ext, document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StorageSetStateBits" => {
                let Data::Storage {
                    document,
                    node,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                match doc.file.set_state_bits(node, args.rdx as u32) {
                    Ok(()) => {
                        doc.dirty = true;
                        persist_if_direct(services, &mut ext, document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StorageStat" | "StreamStat" | "LockStat" => {
                let out = args.rdx;
                if out == 0 {
                    return Ok(STG_E_INVALIDPOINTER);
                }
                let (stat, _) = match object_stat(&ext, &data) {
                    Ok(value) => value,
                    Err(hr) => return Ok(hr),
                };
                write_stat(services, memory, stat, STGM_READWRITE, out, args.r8 as u32)?;
                S_OK
            }
            "StreamRead" | "StreamWrite" => {
                let Data::Stream {
                    document,
                    node,
                    position,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                let writing = name == "StreamWrite";
                if writing && !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let count = args.r8 as u32 as usize;
                if count > 16 * 1024 * 1024 {
                    return Ok(E_INVALIDARG);
                }
                let transferred_out = args.r9;
                if writing {
                    let mut input = vec![0; count];
                    if count != 0 {
                        memory.read_bytes(args.rdx, &mut input).map_err(fault)?;
                    }
                    let Some(doc) = ext.documents.get_mut(&document) else {
                        return Ok(invalid_handle());
                    };
                    match doc.file.write_stream(node, position, &input) {
                        Ok(()) => {
                            doc.dirty = true;
                            if let Some(obj) = ext.objects.get_mut(&args.rcx)
                                && let Data::Stream {
                                    position: current, ..
                                } = &mut obj.data
                            {
                                *current += count as u64;
                            }
                            if transferred_out != 0 {
                                memory
                                    .write_u32(transferred_out, count as u32)
                                    .map_err(fault)?;
                            }
                            persist_if_direct(services, &mut ext, document, Some(memory))
                        }
                        Err(error) => cfb_error(error),
                    }
                } else {
                    let mut output = vec![0; count];
                    let Some(doc) = ext.documents.get(&document) else {
                        return Ok(invalid_handle());
                    };
                    let got = doc
                        .file
                        .read_stream(node, position, &mut output)
                        .unwrap_or(0);
                    if got != 0 {
                        memory
                            .write_bytes(args.rdx, &output[..got])
                            .map_err(fault)?;
                    }
                    if transferred_out != 0 {
                        memory
                            .write_u32(transferred_out, got as u32)
                            .map_err(fault)?;
                    }
                    if let Some(obj) = ext.objects.get_mut(&args.rcx)
                        && let Data::Stream {
                            position: current, ..
                        } = &mut obj.data
                    {
                        *current += got as u64;
                    }
                    if got == count { S_OK } else { S_FALSE }
                }
            }
            "StreamSeek" => {
                let Data::Stream {
                    document,
                    node,
                    position,
                    ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                let Some(doc) = ext.documents.get(&document) else {
                    return Ok(invalid_handle());
                };
                let size = doc.file.stream_size(node).unwrap_or(0);
                let base = match args.r8 as u32 {
                    0 => 0i128,
                    1 => position as i128,
                    2 => size as i128,
                    _ => return Ok(E_INVALIDARG),
                };
                let next = base + args.rdx as i64 as i128;
                if !(0..=i64::MAX as i128).contains(&next) {
                    return Ok(E_INVALIDARG);
                }
                if let Some(obj) = ext.objects.get_mut(&args.rcx)
                    && let Data::Stream {
                        position: current, ..
                    } = &mut obj.data
                {
                    *current = next as u64;
                }
                if args.r9 != 0 {
                    memory.write_u64(args.r9, next as u64).map_err(fault)?;
                }
                S_OK
            }
            "StreamSetSize" => {
                let Data::Stream {
                    document,
                    node,
                    writable,
                    reverted,
                    ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                if !writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let Some(doc) = ext.documents.get_mut(&document) else {
                    return Ok(invalid_handle());
                };
                match doc.file.set_stream_size(node, args.rdx) {
                    Ok(()) => {
                        doc.dirty = true;
                        persist_if_direct(services, &mut ext, document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StreamCopyTo" => {
                let Data::Stream {
                    document,
                    node,
                    position,
                    reverted,
                    ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                let count = args.r8;
                if count > 16 * 1024 * 1024 {
                    return Ok(E_INVALIDARG);
                }
                let Some(target) = ext.objects.get(&args.rdx).map(|object| object.data.clone())
                else {
                    return Ok(E_INVALIDARG);
                };
                let Data::Stream {
                    document: target_document,
                    node: target_node,
                    position: target_position,
                    writable: target_writable,
                    ..
                } = target
                else {
                    return Ok(E_INVALIDARG);
                };
                if !target_writable {
                    return Ok(STG_E_ACCESSDENIED);
                }
                let mut bytes = vec![0; count as usize];
                let got = {
                    let Some(doc) = ext.documents.get(&document) else {
                        return Ok(invalid_handle());
                    };
                    doc.file
                        .read_stream(node, position, &mut bytes)
                        .unwrap_or(0)
                };
                let write_result = {
                    let Some(target_doc) = ext.documents.get_mut(&target_document) else {
                        return Ok(invalid_handle());
                    };
                    target_doc
                        .file
                        .write_stream(target_node, target_position, &bytes[..got])
                };
                match write_result {
                    Ok(()) => {
                        let read_out = args.r9;
                        let written_out = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                        if read_out != 0 {
                            memory.write_u64(read_out, got as u64).map_err(fault)?;
                        }
                        if written_out != 0 {
                            memory.write_u64(written_out, got as u64).map_err(fault)?;
                        }
                        if let Some(obj) = ext.objects.get_mut(&args.rcx)
                            && let Data::Stream {
                                position: current, ..
                            } = &mut obj.data
                        {
                            *current = current.saturating_add(got as u64);
                        }
                        if args.rdx != args.rcx
                            && let Some(obj) = ext.objects.get_mut(&args.rdx)
                            && let Data::Stream {
                                position: current, ..
                            } = &mut obj.data
                        {
                            *current = current.saturating_add(got as u64);
                        }
                        if let Some(target_doc) = ext.documents.get_mut(&target_document) {
                            target_doc.dirty = true;
                        }
                        persist_if_direct(services, &mut ext, target_document, Some(memory))
                    }
                    Err(error) => cfb_error(error),
                }
            }
            "StreamCommit" => {
                let Data::Stream {
                    document, reverted, ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if reverted {
                    return Ok(STG_E_REVERTED);
                }
                // In transacted mode a stream commit is only a buffer flush;
                // the backing image must not change until IStorage::Commit.
                persist_if_direct(services, &mut ext, document, Some(memory))
            }
            "StreamRevert" => S_OK,
            "StreamClone" => {
                let Data::Stream {
                    document,
                    node,
                    position,
                    writable,
                    reverted,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if args.rdx == 0 {
                    return Ok(E_POINTER);
                }
                memory.write_u64(args.rdx, 0).map_err(fault)?;
                let address = allocate_object_locked(
                    &mut ext,
                    memory,
                    Kind::Stream,
                    Data::Stream {
                        document,
                        node,
                        position,
                        writable,
                        reverted,
                    },
                )?;
                if address == 0 {
                    return Ok(E_OUTOFMEMORY);
                }
                memory.write_u64(args.rdx, address).map_err(fault)?;
                S_OK
            }
            "StreamLockRegion" | "StreamUnlockRegion" => E_NOTIMPL,
            "EnumNext" => {
                let Data::EnumStat {
                    document,
                    items,
                    index,
                    ..
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                let requested = args.rdx as u32 as usize;
                if requested == 0 || args.r8 == 0 {
                    return Ok(E_INVALIDARG);
                }
                let mut position = index;
                let mut written = 0usize;
                while written < requested && position < items.len() {
                    let id = items[position];
                    position += 1;
                    let Some(doc) = ext.documents.get(&document) else {
                        return Ok(invalid_handle());
                    };
                    if let Ok(stat) = doc.file.stat(id) {
                        write_stat(
                            services,
                            memory,
                            stat,
                            STGM_READWRITE,
                            args.r8 + written as u64 * 80,
                            0,
                        )?;
                        written += 1;
                    }
                }
                if let Some(obj) = ext.objects.get_mut(&args.rcx)
                    && let Data::EnumStat { index: current, .. } = &mut obj.data
                {
                    *current = position;
                }
                if args.r9 != 0 {
                    memory.write_u32(args.r9, written as u32).map_err(fault)?;
                }
                if written == requested { S_OK } else { S_FALSE }
            }
            "EnumSkip" => {
                let Data::EnumStat { items, index, .. } = data else {
                    return Ok(E_INVALIDARG);
                };
                let next = index.saturating_add(args.rdx as usize);
                let complete = next < items.len();
                if let Some(obj) = ext.objects.get_mut(&args.rcx)
                    && let Data::EnumStat {
                        index: current,
                        items,
                        ..
                    } = &mut obj.data
                {
                    *current = next.min(items.len());
                }
                if complete { S_OK } else { S_FALSE }
            }
            "EnumReset" => {
                if let Some(obj) = ext.objects.get_mut(&args.rcx)
                    && let Data::EnumStat { index, .. } = &mut obj.data
                {
                    *index = 0;
                }
                S_OK
            }
            "EnumClone" => {
                let Data::EnumStat {
                    document,
                    parent,
                    items,
                    index,
                } = data
                else {
                    return Ok(E_INVALIDARG);
                };
                if args.rdx == 0 {
                    return Ok(E_POINTER);
                }
                memory.write_u64(args.rdx, 0).map_err(fault)?;
                let address = allocate_object_locked(
                    &mut ext,
                    memory,
                    Kind::EnumStat,
                    Data::EnumStat {
                        document,
                        parent,
                        items,
                        index,
                    },
                )?;
                if address == 0 {
                    return Ok(E_OUTOFMEMORY);
                }
                memory.write_u64(args.rdx, address).map_err(fault)?;
                S_OK
            }
            "LockReadAt" | "LockWriteAt" => {
                let Data::LockBytes { .. } = data else {
                    return Ok(E_INVALIDARG);
                };
                let offset = args.rdx;
                let buffer = args.r8;
                let count = args.r9 as u32 as usize;
                if count > 64 * 1024 * 1024 {
                    return Ok(E_INVALIDARG);
                }
                let transferred_out = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                if name == "LockReadAt" {
                    let Some(obj) = ext.objects.get(&args.rcx) else {
                        return Err(ExitReason::IllegalInstruction(0xfe));
                    };
                    let Data::LockBytes { bytes, .. } = &obj.data else {
                        return Ok(E_INVALIDARG);
                    };
                    let available = if usize::try_from(offset)
                        .ok()
                        .is_some_and(|start| start <= bytes.len())
                    {
                        bytes.len() - offset as usize
                    } else {
                        0
                    }
                    .min(count);
                    if available != 0 {
                        let start = offset as usize;
                        let mut output = vec![0; available];
                        output.copy_from_slice(&bytes[start..start + available]);
                        memory.write_bytes(buffer, &output).map_err(fault)?;
                    }
                    if transferred_out != 0 {
                        memory
                            .write_u32(transferred_out, available as u32)
                            .map_err(fault)?;
                    }
                    S_OK
                } else {
                    let mut input = vec![0; count];
                    if count != 0 {
                        memory.read_bytes(buffer, &mut input).map_err(fault)?;
                    }
                    let Some(obj) = ext.objects.get_mut(&args.rcx) else {
                        return Err(ExitReason::IllegalInstruction(0xfe));
                    };
                    let Data::LockBytes { bytes, .. } = &mut obj.data else {
                        return Ok(E_INVALIDARG);
                    };
                    let Ok(start) = usize::try_from(offset) else {
                        return Ok(E_INVALIDARG);
                    };
                    let Some(end) = start.checked_add(count) else {
                        return Ok(E_INVALIDARG);
                    };
                    if bytes.len() < end {
                        bytes.resize(end, 0);
                    }
                    bytes[start..end].copy_from_slice(&input);
                    if transferred_out != 0 {
                        memory
                            .write_u32(transferred_out, count as u32)
                            .map_err(fault)?;
                    }
                    let (hglobal, image) = {
                        let Some(obj) = ext.objects.get(&args.rcx) else {
                            return Err(ExitReason::IllegalInstruction(0xfe));
                        };
                        let Data::LockBytes { bytes, hglobal, .. } = &obj.data else {
                            return Ok(E_INVALIDARG);
                        };
                        (*hglobal, bytes.clone())
                    };
                    if mirror_lockbytes_hglobal(memory, hglobal, &image) {
                        S_OK
                    } else {
                        STG_E_WRITEFAULT
                    }
                }
            }
            "LockFlush" => {
                let (hglobal, image) = {
                    let Some(obj) = ext.objects.get(&args.rcx) else {
                        return Err(ExitReason::IllegalInstruction(0xfe));
                    };
                    let Data::LockBytes { bytes, hglobal, .. } = &obj.data else {
                        return Ok(E_INVALIDARG);
                    };
                    (*hglobal, bytes.clone())
                };
                if mirror_lockbytes_hglobal(memory, hglobal, &image) {
                    S_OK
                } else {
                    STG_E_WRITEFAULT
                }
            }
            "LockSetSize" => {
                let Some(obj) = ext.objects.get_mut(&args.rcx) else {
                    return Err(ExitReason::IllegalInstruction(0xfe));
                };
                let Data::LockBytes { bytes, .. } = &mut obj.data else {
                    return Ok(E_INVALIDARG);
                };
                let Ok(size) = usize::try_from(args.rdx) else {
                    return Ok(E_INVALIDARG);
                };
                if size > 256 * 1024 * 1024 {
                    return Ok(E_OUTOFMEMORY);
                }
                bytes.resize(size, 0);
                let (hglobal, image) = {
                    let Some(obj) = ext.objects.get(&args.rcx) else {
                        return Err(ExitReason::IllegalInstruction(0xfe));
                    };
                    let Data::LockBytes { bytes, hglobal, .. } = &obj.data else {
                        return Ok(E_INVALIDARG);
                    };
                    (*hglobal, bytes.clone())
                };
                if mirror_lockbytes_hglobal(memory, hglobal, &image) {
                    S_OK
                } else {
                    STG_E_WRITEFAULT
                }
            }
            "LockRegion" | "LockUnlockRegion" => {
                let Some(obj) = ext.objects.get_mut(&args.rcx) else {
                    return Err(ExitReason::IllegalInstruction(0xfe));
                };
                let Data::LockBytes { locks, .. } = &mut obj.data else {
                    return Ok(E_INVALIDARG);
                };
                let range = (args.rdx, args.r8);
                if name == "LockRegion" {
                    if locks.len() >= 64
                        || locks
                            .iter()
                            .any(|&(start, len)| start < range.0 + range.1 && range.0 < start + len)
                    {
                        return Ok(STG_E_ACCESSDENIED);
                    }
                    locks.push(range);
                } else {
                    if let Some(index) = locks.iter().position(|&item| item == range) {
                        locks.remove(index);
                    } else {
                        return Ok(STG_E_NOTFOUND);
                    }
                }
                S_OK
            }
            _ => STG_E_INVALIDFUNCTION,
        };
        Ok(value)
    })();
    Ok((hr? as u32) as u64)
}

pub(crate) fn register_object_methods(
    registry: &mut ImportRegistry,
    services: &Arc<ServicesState>,
) {
    const NAMES: &[&str] = &[
        "QueryInterface",
        "AddRef",
        "Release",
        "StorageCreateStream",
        "StorageOpenStream",
        "StorageCreateStorage",
        "StorageOpenStorage",
        "StorageCopyTo",
        "StorageMoveElementTo",
        "StorageCommit",
        "StorageRevert",
        "StorageEnumElements",
        "StorageDestroyElement",
        "StorageRenameElement",
        "StorageSetElementTimes",
        "StorageSetClass",
        "StorageSetStateBits",
        "StorageStat",
        "StreamRead",
        "StreamWrite",
        "StreamSeek",
        "StreamSetSize",
        "StreamCopyTo",
        "StreamCommit",
        "StreamRevert",
        "StreamLockRegion",
        "StreamUnlockRegion",
        "StreamStat",
        "StreamClone",
        "LockReadAt",
        "LockWriteAt",
        "LockFlush",
        "LockSetSize",
        "LockRegion",
        "LockUnlockRegion",
        "LockStat",
        "EnumNext",
        "EnumSkip",
        "EnumReset",
        "EnumClone",
    ];
    for &name in NAMES {
        let services = Arc::clone(services);
        let name_static: &'static str = name;
        registry.register_with_status(
            MODULE,
            name,
            ServiceStatus::Partial,
            move |args, _, memory| method_impl(&services, name_static, args, memory),
        );
    }
    let trampolines = registry.dynamic_trampolines();
    let mut methods = BTreeMap::new();
    for &name in NAMES {
        if let Some(index) = registry.service_index(MODULE, name) {
            methods.insert(name, trampolines.expose(index));
        }
    }
    ole_state(services).methods = Some(methods);
}
