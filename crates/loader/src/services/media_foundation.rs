// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest Media Foundation clock and a bounded subset of IMFAttributes.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const MODULE: &str = "mfplat.dll";
const METHODS_MODULE: &str = "xenora_mf_attributes.dll";
const SLOT_COUNT: usize = 33;
const OBJECT_BYTES: usize = 8 * (1 + SLOT_COUNT);
const MAX_STORES: usize = 256;
const MAX_ATTRIBUTES: usize = 256;

const E_NOTIMPL: u64 = 0x8000_4001;
const E_NOINTERFACE: u64 = 0x8000_4002;
const E_POINTER: u64 = 0x8000_4003;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const MF_E_INVALIDTYPE: u64 = 0xc00d_36bd;
const MF_E_ATTRIBUTENOTFOUND: u64 = 0xc00d_36e6;
const UNSUPPORTED_RECEIVER: ExitReason = ExitReason::IllegalInstruction(0xfe);

type Guid = [u8; 16];
type Outcome = Result<u64, ExitReason>;
const IID_UNKNOWN: Guid = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_ATTRIBUTES: Guid = [
    0x21, 0xd9, 0xd2, 0x2c, 0x47, 0xc4, 0xa7, 0x44, 0xa1, 0x3c, 0x4a, 0xda, 0xbf, 0xc2, 0x47, 0xe3,
];

#[derive(Clone, Copy)]
enum Attribute {
    Uint32(u32),
    Guid(Guid),
}

impl Attribute {
    fn kind(self) -> u32 {
        match self {
            Self::Uint32(_) => 19, // MF_ATTRIBUTE_UINT32 (VT_UI4)
            Self::Guid(_) => 72,   // MF_ATTRIBUTE_GUID (VT_CLSID)
        }
    }
}

struct Store {
    references: u32,
    values: BTreeMap<Guid, Attribute>,
}

impl Store {
    fn insert(&mut self, key: Guid, value: Attribute) -> u64 {
        if self.values.len() == MAX_ATTRIBUTES && !self.values.contains_key(&key) {
            return E_OUTOFMEMORY;
        }
        self.values.insert(key, value);
        0
    }
}

#[derive(Default)]
struct Stores {
    heap: Option<u64>,
    objects: BTreeMap<u64, Store>,
}

impl Stores {
    fn create(
        &mut self,
        memory: &mut GuestMemory,
        output: u64,
        initial_size: u32,
        methods: &[u64; SLOT_COUNT],
    ) -> Outcome {
        if output == 0 {
            return Ok(E_POINTER);
        }
        memory
            .write_u64(output, 0)
            .map_err(ExitReason::MemoryFault)?;
        if initial_size as usize > MAX_ATTRIBUTES || self.objects.len() == MAX_STORES {
            return Ok(E_OUTOFMEMORY);
        }
        let heap = match self.heap {
            Some(heap) => heap,
            None => {
                let Some(heap) = memory.create_private_heap(0) else {
                    return Ok(E_OUTOFMEMORY);
                };
                self.heap = Some(heap);
                heap
            }
        };
        let Ok(address) = memory.map_heap_allocation(heap, OBJECT_BYTES) else {
            self.destroy_empty_heap(memory);
            return Ok(E_OUTOFMEMORY);
        };
        let mut object = [0u8; OBJECT_BYTES];
        object[..8].copy_from_slice(&(address + 8).to_le_bytes());
        let (slots, _) = object[8..].as_chunks_mut::<8>();
        for (slot, method) in slots.iter_mut().zip(methods) {
            *slot = method.to_le_bytes();
        }
        if let Err(error) = memory
            .write_bytes(address, &object)
            .and_then(|()| memory.write_u64(output, address))
        {
            memory.release_heap_allocation(heap, address);
            self.destroy_empty_heap(memory);
            return Err(ExitReason::MemoryFault(error));
        }
        self.objects.insert(
            address,
            Store {
                references: 1,
                values: BTreeMap::new(),
            },
        );
        Ok(0)
    }

    fn release(&mut self, memory: &mut GuestMemory, address: u64) -> Outcome {
        let store = self.objects.get_mut(&address).ok_or(UNSUPPORTED_RECEIVER)?;
        if store.references > 1 {
            store.references -= 1;
            return Ok(u64::from(store.references));
        }
        let heap = self.heap.ok_or(UNSUPPORTED_RECEIVER)?;
        if !memory.release_heap_allocation(heap, address) {
            return Err(UNSUPPORTED_RECEIVER);
        }
        self.objects.remove(&address);
        self.destroy_empty_heap(memory);
        Ok(0)
    }

    fn destroy_empty_heap(&mut self, memory: &mut GuestMemory) {
        if self.objects.is_empty()
            && let Some(heap) = self.heap.take()
        {
            memory.destroy_private_heap(heap);
        }
    }
}

#[derive(Clone, Copy)]
enum Method {
    QueryInterface,
    AddRef,
    Release,
    GetItemType,
    GetUint32,
    GetGuid,
    DeleteItem,
    DeleteAllItems,
    SetUint32,
    SetGuid,
    GetCount,
}

// Public IMFAttributes vtable order, indexed from IUnknown::QueryInterface.
const METHODS: [(usize, &str, Method); 11] = [
    (0, "QueryInterface", Method::QueryInterface),
    (1, "AddRef", Method::AddRef),
    (2, "Release", Method::Release),
    (4, "GetItemType", Method::GetItemType),
    (7, "GetUINT32", Method::GetUint32),
    (10, "GetGUID", Method::GetGuid),
    (19, "DeleteItem", Method::DeleteItem),
    (20, "DeleteAllItems", Method::DeleteAllItems),
    (21, "SetUINT32", Method::SetUint32),
    (24, "SetGUID", Method::SetGuid),
    (30, "GetCount", Method::GetCount),
];

fn read_guid(memory: &GuestMemory, address: u64) -> Result<Guid, ExitReason> {
    let mut guid = [0; 16];
    memory
        .read_bytes(address, &mut guid)
        .map_err(ExitReason::MemoryFault)?;
    Ok(guid)
}

fn call_method(
    method: Method,
    stores: &mut Stores,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome {
    if matches!(method, Method::Release) {
        return stores.release(memory, args.rcx);
    }
    let store = stores
        .objects
        .get_mut(&args.rcx)
        .ok_or(UNSUPPORTED_RECEIVER)?;
    match method {
        Method::QueryInterface => {
            if args.r8 == 0 {
                return Ok(E_POINTER);
            }
            let iid = if args.rdx != 0 {
                Some(read_guid(memory, args.rdx)?)
            } else {
                None
            };
            memory
                .write_u64(args.r8, 0)
                .map_err(ExitReason::MemoryFault)?;
            match iid {
                None => return Ok(E_POINTER),
                Some(IID_UNKNOWN | IID_ATTRIBUTES) => {}
                Some(_) => return Ok(E_NOINTERFACE),
            }
            let Some(references) = store.references.checked_add(1) else {
                return Ok(E_OUTOFMEMORY);
            };
            memory
                .write_u64(args.r8, args.rcx)
                .map_err(ExitReason::MemoryFault)?;
            store.references = references;
            Ok(0)
        }
        Method::AddRef => {
            store.references = store
                .references
                .checked_add(1)
                .ok_or(UNSUPPORTED_RECEIVER)?;
            Ok(u64::from(store.references))
        }
        Method::Release => unreachable!("released before looking up the store"),
        Method::GetCount => {
            if args.rdx == 0 {
                return Ok(E_POINTER);
            }
            memory
                .write_u32(args.rdx, store.values.len() as u32)
                .map_err(ExitReason::MemoryFault)?;
            Ok(0)
        }
        Method::DeleteAllItems => {
            store.values.clear();
            Ok(0)
        }
        _ => attribute_method(method, store, args, memory),
    }
}

fn attribute_method(
    method: Method,
    store: &mut Store,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome {
    if args.rdx == 0 {
        return Ok(E_POINTER);
    }
    let key = read_guid(memory, args.rdx)?;
    match method {
        Method::SetUint32 => Ok(store.insert(key, Attribute::Uint32(args.r8 as u32))),
        Method::SetGuid => {
            if args.r8 == 0 {
                return Ok(E_POINTER);
            }
            let value = read_guid(memory, args.r8)?;
            Ok(store.insert(key, Attribute::Guid(value)))
        }
        Method::DeleteItem => {
            store.values.remove(&key);
            Ok(0)
        }
        Method::GetItemType | Method::GetUint32 | Method::GetGuid => {
            if args.r8 == 0 {
                return Ok(E_POINTER);
            }
            let Some(&value) = store.values.get(&key) else {
                return Ok(MF_E_ATTRIBUTENOTFOUND);
            };
            match (method, value) {
                (Method::GetItemType, value) => memory.write_u32(args.r8, value.kind()),
                (Method::GetUint32, Attribute::Uint32(value)) => memory.write_u32(args.r8, value),
                (Method::GetGuid, Attribute::Guid(value)) => memory.write_bytes(args.r8, &value),
                _ => return Ok(MF_E_INVALIDTYPE),
            }
            .map_err(ExitReason::MemoryFault)?;
            Ok(0)
        }
        _ => unreachable!("only methods that take a key reach this dispatch"),
    }
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let clock = state.clock.clone();
    registry.register_with_status(
        MODULE,
        "MFGetSystemTime",
        ServiceStatus::Partial,
        move |_, _, _| Ok(clock.performance_count()),
    );

    // The method names are Xenora's vtable trampolines. Only the functions
    // above and below are public MFPlat exports.
    let trampolines = registry.dynamic_trampolines();
    registry.register_with_status(
        METHODS_MODULE,
        "UnsupportedMethod",
        ServiceStatus::Partial,
        |_, _, _| Ok(E_NOTIMPL),
    );
    let address = |registry: &ImportRegistry, name| {
        trampolines.expose(
            registry
                .service_index(METHODS_MODULE, name)
                .expect("registered Media Foundation method"),
        )
    };
    let mut vtable = [address(registry, "UnsupportedMethod"); SLOT_COUNT];
    let stores = Arc::new(Mutex::new(Stores::default()));
    for (slot, name, method) in METHODS {
        let stores = stores.clone();
        registry.register_with_status(
            METHODS_MODULE,
            name,
            ServiceStatus::Partial,
            move |args, _, memory| {
                call_method(
                    method,
                    &mut stores.lock().expect("guest Media Foundation stores"),
                    args,
                    memory,
                )
            },
        );
        vtable[slot] = address(registry, name);
    }
    registry.register_with_status(
        MODULE,
        "MFCreateAttributes",
        ServiceStatus::Partial,
        move |args, _, memory| {
            stores
                .lock()
                .expect("guest Media Foundation stores")
                .create(memory, args.rcx, args.rdx as u32, &vtable)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    #[test]
    fn final_release_frees_the_private_heap_slot() {
        let mut memory = GuestMemory::new();
        let output = 0x1000;
        memory
            .map_region(output, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut stores = Stores::default();
        let methods = [0; SLOT_COUNT];
        assert_eq!(stores.create(&mut memory, output, 0, &methods), Ok(0));
        let first = memory.read_u64(output).unwrap();
        let heap = stores.heap.unwrap();
        assert_eq!(stores.create(&mut memory, output, 0, &methods), Ok(0));
        let second = memory.read_u64(output).unwrap();
        assert_ne!(first, second);

        assert_eq!(stores.release(&mut memory, first), Ok(0));
        assert!(memory.has_heap(heap));
        assert_eq!(stores.release(&mut memory, second), Ok(0));
        assert!(!memory.has_heap(heap));
        assert!(stores.heap.is_none());
        assert!(stores.objects.is_empty());
        assert!(memory.read_u64(first).is_err());
        assert!(memory.read_u64(second).is_err());

        assert_eq!(stores.create(&mut memory, output, 0, &methods), Ok(0));
        assert_ne!(stores.heap, Some(heap));
        let recreated = memory.read_u64(output).unwrap();
        assert_eq!(stores.release(&mut memory, recreated), Ok(0));
    }
}
