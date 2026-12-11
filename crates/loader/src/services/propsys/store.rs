// SPDX-License-Identifier: GPL-3.0-or-later

//! The in-memory property store created by `PSCreateMemoryPropertyStore`.
//!
//! One store is one reference-counted object with up to four guest-visible
//! views, one per interface, all sharing the store's reference count:
//!
//! | Interface | Vtable after `IUnknown` |
//! |---|---|
//! | `IPropertyStore` | `GetCount`, `GetAt`, `GetValue`, `SetValue`, `Commit` |
//! | `IPropertyStoreCapabilities` | `IsPropertyWritable` |
//! | `INamedPropertyStore` | `GetNamedValue`, `SetNamedValue`, `GetNameCount`, `GetNameAt` |
//! | `IPersistSerializedPropStorage` | `SetFlags`, `SetPropertyStorage`, `GetPropertyStorage` |
//!
//! The IIDs and the method order come from the public `propsys.h` header.
//!
//! # Semantics
//!
//! Values live on the host as [`PropValue`]s; the guest only ever sees copies
//! it owns, so releasing the last reference destroys every stored value and
//! nothing dangles. `SetValue` is visible to `GetValue`, `GetCount` and
//! `GetAt` at once: an in-memory store has nothing to write, so `Commit` only
//! reports whether the store is read-only. Setting `VT_EMPTY` removes a
//! property, as Learn documents for `IPropertyStore::SetValue`. Keyed and
//! named properties are separate namespaces, and `GetCount` counts the keyed
//! ones. A view whose store was destroyed is not in the registry, so calling
//! through it stops the guest instead of touching freed state.

use super::guest;
use super::serialization::{
    self, Contents, DecodeError, EncodeError, MAX_BYTES, MAX_PROPERTIES, NAMED_FORMAT_ID,
    PropertyKey,
};
use super::value::PropValue;
use super::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, NOT_MODELLED, Outcome,
    S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDHEADER, fault,
};
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use crate::services::{ServicesState, oleauto};
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard};

const MODULE: &str = "xenora_propsys_objects.dll";

const FPSPS_READONLY: u32 = 0x1;
const FPSPS_KNOWN: u32 = 0x3;
/// `sizeof(PROPERTYKEY)`: a `GUID` and a `DWORD`.
const KEY_BYTES: usize = 20;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    let mut i = 0;
    while i < 4 {
        out[i] = a[i];
        i += 1;
    }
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
const IID_PROPERTY_STORE: [u8; 16] = guid(
    0x886d_8eeb,
    0x8cf2,
    0x4446,
    [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99],
);
const IID_CAPABILITIES: [u8; 16] = guid(
    0xc8e2_d566,
    0x186e,
    0x4d49,
    [0xbf, 0x41, 0x69, 0x09, 0xea, 0xd5, 0x6a, 0xcc],
);
const IID_NAMED: [u8; 16] = guid(
    0x7160_4b0f,
    0x97b0,
    0x4764,
    [0x85, 0x77, 0x2f, 0x13, 0xe9, 0x8a, 0x14, 0x22],
);
const IID_PERSIST: [u8; 16] = guid(
    0xe318_ad57,
    0x0aa0,
    0x450f,
    [0xac, 0xa5, 0x6f, 0xab, 0x71, 0x03, 0xd9, 0x17],
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Iface {
    Store,
    Capabilities,
    Named,
    Persist,
}

impl Iface {
    fn index(self) -> usize {
        match self {
            Self::Store => 0,
            Self::Capabilities => 1,
            Self::Named => 2,
            Self::Persist => 3,
        }
    }

    /// The vtable, `IUnknown` first.
    fn methods(self) -> &'static [&'static str] {
        match self {
            Self::Store => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetCount",
                "GetAt",
                "GetValue",
                "SetValue",
                "Commit",
            ],
            Self::Capabilities => &["QueryInterface", "AddRef", "Release", "IsPropertyWritable"],
            Self::Named => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetNamedValue",
                "SetNamedValue",
                "GetNameCount",
                "GetNameAt",
            ],
            Self::Persist => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "SetFlags",
                "SetPropertyStorage",
                "GetPropertyStorage",
            ],
        }
    }
}

/// Every distinct hidden method, registered once.
const ALL_METHODS: &[&str] = &[
    "QueryInterface",
    "AddRef",
    "Release",
    "GetCount",
    "GetAt",
    "GetValue",
    "SetValue",
    "Commit",
    "IsPropertyWritable",
    "GetNamedValue",
    "SetNamedValue",
    "GetNameCount",
    "GetNameAt",
    "SetFlags",
    "SetPropertyStorage",
    "GetPropertyStorage",
];

fn iface_for(iid: &[u8; 16]) -> Option<Iface> {
    if *iid == IID_UNKNOWN || *iid == IID_PROPERTY_STORE {
        Some(Iface::Store)
    } else if *iid == IID_CAPABILITIES {
        Some(Iface::Capabilities)
    } else if *iid == IID_NAMED {
        Some(Iface::Named)
    } else if *iid == IID_PERSIST {
        Some(Iface::Persist)
    } else {
        None
    }
}

struct Store {
    references: u32,
    flags: u32,
    contents: Contents,
    /// The view address of each interface, zero until it is first requested.
    views: [u64; 4],
}

impl Store {
    fn entries(&self) -> usize {
        self.contents.keyed.len() + self.contents.named.len()
    }

    fn budget(&self) -> usize {
        let keyed: usize = self
            .contents
            .keyed
            .iter()
            .map(|(_, value)| value.payload_bytes())
            .sum();
        let named: usize = self
            .contents
            .named
            .iter()
            .map(|(name, value)| name.len() * 2 + value.payload_bytes())
            .sum();
        keyed + named
    }

    fn read_only(&self) -> bool {
        self.flags & FPSPS_READONLY != 0
    }
}

/// Property store registry: the hidden vtable entries, the heap the vtables
/// live on, every live store and every live view.
#[derive(Default)]
pub(crate) struct PropSys {
    methods: Option<BTreeMap<&'static str, u64>>,
    heap: Option<u64>,
    stores: BTreeMap<u64, Store>,
    /// View address to its store and interface.
    views: BTreeMap<u64, (u64, Iface)>,
}

fn guard(state: &ServicesState) -> MutexGuard<'_, PropSys> {
    state.propsys.lock().expect("property store state")
}

fn result(code: i32) -> Outcome<u64> {
    Ok(u64::from(code as u32))
}

fn new_view(ps: &mut PropSys, memory: &mut GuestMemory, iface: Iface) -> Outcome<u64> {
    let Some(methods) = ps.methods.clone() else {
        return Ok(0);
    };
    let heap = match ps.heap.filter(|heap| memory.has_heap(*heap)) {
        Some(heap) => heap,
        None => {
            let Some(heap) = memory.create_private_heap(0) else {
                return Ok(0);
            };
            ps.heap = Some(heap);
            heap
        }
    };
    let names = iface.methods();
    let bytes = 8 + names.len() * 8;
    let Ok(address) = memory.map_heap_allocation(heap, bytes) else {
        return Ok(0);
    };
    let mut image = vec![0u8; bytes];
    image[..8].copy_from_slice(&(address + 8).to_le_bytes());
    for (index, name) in names.iter().enumerate() {
        let entry = methods.get(name).copied().unwrap_or(0);
        image[8 + index * 8..16 + index * 8].copy_from_slice(&entry.to_le_bytes());
    }
    if let Err(error) = memory.write_bytes(address, &image) {
        memory.release_heap_allocation(heap, address);
        return Err(fault(error));
    }
    Ok(address)
}

/// The guest pointer of `iface` on the store `canonical`, created on first use.
/// Zero means the vtable could not be allocated.
fn view_for(
    state: &ServicesState,
    memory: &mut GuestMemory,
    canonical: u64,
    iface: Iface,
) -> Outcome<u64> {
    let mut ps = guard(state);
    let existing = ps.stores.get(&canonical).ok_or(NOT_MODELLED)?.views[iface.index()];
    if existing != 0 {
        return Ok(existing);
    }
    let view = new_view(&mut ps, memory, iface)?;
    if view == 0 {
        return Ok(0);
    }
    ps.views.insert(view, (canonical, iface));
    if let Some(store) = ps.stores.get_mut(&canonical) {
        store.views[iface.index()] = view;
    }
    Ok(view)
}

/// `PSCreateMemoryPropertyStore`: a new empty store, returned as `iid`. The
/// creation reference belongs to the returned pointer, whichever view it is.
pub(super) fn create_memory_store(
    state: &ServicesState,
    memory: &mut GuestMemory,
    iid: &[u8; 16],
) -> Outcome<Result<u64, i32>> {
    let Some(iface) = iface_for(iid) else {
        return Ok(Err(E_NOINTERFACE));
    };
    let canonical = {
        let mut ps = guard(state);
        let view = new_view(&mut ps, memory, Iface::Store)?;
        if view == 0 {
            return Ok(Err(E_OUTOFMEMORY));
        }
        let mut views = [0u64; 4];
        views[Iface::Store.index()] = view;
        ps.stores.insert(
            view,
            Store {
                references: 1,
                flags: 0,
                contents: Contents::default(),
                views,
            },
        );
        ps.views.insert(view, (view, Iface::Store));
        view
    };
    let pointer = view_for(state, memory, canonical, iface)?;
    if pointer == 0 {
        release(state, memory, canonical)?;
        return Ok(Err(E_OUTOFMEMORY));
    }
    Ok(Ok(pointer))
}

fn canonical_of(state: &ServicesState, address: u64) -> Outcome<u64> {
    guard(state)
        .views
        .get(&address)
        .map(|(canonical, _)| *canonical)
        .ok_or(NOT_MODELLED)
}

fn add_ref(state: &ServicesState, canonical: u64) -> Outcome<u32> {
    let mut ps = guard(state);
    let store = ps.stores.get_mut(&canonical).ok_or(NOT_MODELLED)?;
    store.references = store.references.checked_add(1).ok_or(NOT_MODELLED)?;
    Ok(store.references)
}

fn release(state: &ServicesState, memory: &mut GuestMemory, address: u64) -> Outcome<u32> {
    let mut ps = guard(state);
    let canonical = ps.views.get(&address).ok_or(NOT_MODELLED)?.0;
    let store = ps.stores.get_mut(&canonical).ok_or(NOT_MODELLED)?;
    store.references = store.references.saturating_sub(1);
    let remaining = store.references;
    if remaining == 0 {
        let store = ps.stores.remove(&canonical).ok_or(NOT_MODELLED)?;
        let heap = ps.heap.ok_or(NOT_MODELLED)?;
        for view in store.views.into_iter().filter(|view| *view != 0) {
            ps.views.remove(&view);
            memory.release_heap_allocation(heap, view);
        }
    }
    Ok(remaining)
}

fn read_key(memory: &GuestMemory, address: u64) -> Outcome<PropertyKey> {
    let mut raw = [0u8; KEY_BYTES];
    memory.read_bytes(address, &mut raw).map_err(fault)?;
    let mut fmtid = [0u8; 16];
    fmtid.copy_from_slice(&raw[..16]);
    Ok(PropertyKey {
        fmtid,
        pid: u32::from_le_bytes(raw[16..20].try_into().expect("4 bytes")),
    })
}

fn write_key(memory: &mut GuestMemory, address: u64, key: &PropertyKey) -> Outcome<()> {
    let mut raw = [0u8; KEY_BYTES];
    raw[..16].copy_from_slice(&key.fmtid);
    raw[16..].copy_from_slice(&key.pid.to_le_bytes());
    memory.write_bytes(address, &raw).map_err(fault)
}

/// Run `read` against the store `canonical` under the registry lock.
fn with_store<T>(
    state: &ServicesState,
    canonical: u64,
    read: impl FnOnce(&mut Store) -> T,
) -> Outcome<T> {
    let mut ps = guard(state);
    Ok(read(ps.stores.get_mut(&canonical).ok_or(NOT_MODELLED)?))
}

fn query_interface(
    state: &ServicesState,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome<u64> {
    if args.r8 == 0 {
        return result(E_POINTER);
    }
    memory.write_u64(args.r8, 0).map_err(fault)?;
    if args.rdx == 0 {
        return result(E_POINTER);
    }
    let mut iid = [0u8; 16];
    memory.read_bytes(args.rdx, &mut iid).map_err(fault)?;
    let canonical = canonical_of(state, args.rcx)?;
    let Some(iface) = iface_for(&iid) else {
        return result(E_NOINTERFACE);
    };
    let pointer = view_for(state, memory, canonical, iface)?;
    if pointer == 0 {
        return result(E_OUTOFMEMORY);
    }
    add_ref(state, canonical)?;
    memory.write_u64(args.r8, pointer).map_err(fault)?;
    result(S_OK)
}

/// Store a value, or remove the property for `VT_EMPTY`, under the documented
/// limits. `slot` selects the property; names are compared exactly.
enum Slot {
    Key(PropertyKey),
    Name(Vec<u16>),
}

fn set_property(store: &mut Store, slot: Slot, value: PropValue) -> i32 {
    if store.read_only() {
        return STG_E_ACCESSDENIED;
    }
    let empty = matches!(value, PropValue::Empty);
    match &slot {
        Slot::Key(key) => {
            let position = store
                .contents
                .keyed
                .iter()
                .position(|(have, _)| have == key);
            match (position, empty) {
                (Some(index), true) => {
                    store.contents.keyed.remove(index);
                    return S_OK;
                }
                (None, true) => return S_OK,
                _ => {}
            }
            if position.is_none() && store.entries() >= MAX_PROPERTIES {
                return E_OUTOFMEMORY;
            }
        }
        Slot::Name(name) => {
            let position = store
                .contents
                .named
                .iter()
                .position(|(have, _)| have == name);
            match (position, empty) {
                (Some(index), true) => {
                    store.contents.named.remove(index);
                    return S_OK;
                }
                (None, true) => return S_OK,
                _ => {}
            }
            if position.is_none() && store.entries() >= MAX_PROPERTIES {
                return E_OUTOFMEMORY;
            }
        }
    }
    if store.budget() + value.payload_bytes() > MAX_BYTES {
        return E_OUTOFMEMORY;
    }
    match slot {
        Slot::Key(key) => match store
            .contents
            .keyed
            .iter_mut()
            .find(|(have, _)| *have == key)
        {
            Some(entry) => entry.1 = value,
            None => store.contents.keyed.push((key, value)),
        },
        Slot::Name(name) => match store
            .contents
            .named
            .iter_mut()
            .find(|(have, _)| *have == name)
        {
            Some(entry) => entry.1 = value,
            None => store.contents.named.push((name, value)),
        },
    }
    S_OK
}

fn answer_with_value(
    state: &ServicesState,
    memory: &mut GuestMemory,
    destination: u64,
    found: Option<PropValue>,
) -> Outcome<u64> {
    let Some(value) = found else {
        guest::write_empty(memory, destination)?;
        return result(S_OK);
    };
    match guest::write_value(state, memory, destination, &value)? {
        Ok(()) => result(S_OK),
        Err(code) => {
            guest::write_empty(memory, destination)?;
            result(code)
        }
    }
}

pub(super) fn decode_failure(error: &DecodeError) -> i32 {
    match error {
        DecodeError::Truncated | DecodeError::Malformed(_) => STG_E_INVALIDHEADER,
        DecodeError::Unsupported(_) => E_NOTIMPL,
        DecodeError::TooLarge => E_OUTOFMEMORY,
    }
}

fn dispatch(
    state: &Arc<ServicesState>,
    name: &str,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Outcome<u64> {
    match name {
        "QueryInterface" => query_interface(state, args, memory),
        "AddRef" => {
            let canonical = canonical_of(state, args.rcx)?;
            add_ref(state, canonical).map(u64::from)
        }
        "Release" => release(state, memory, args.rcx).map(u64::from),
        "GetCount" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 {
                return result(E_POINTER);
            }
            let count = with_store(state, canonical, |store| store.contents.keyed.len() as u32)?;
            memory.write_u32(args.rdx, count).map_err(fault)?;
            result(S_OK)
        }
        "GetAt" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.r8 == 0 {
                return result(E_POINTER);
            }
            let index = args.rdx as u32 as usize;
            let key = with_store(state, canonical, |store| {
                store.contents.keyed.get(index).map(|(key, _)| *key)
            })?;
            match key {
                Some(key) => {
                    write_key(memory, args.r8, &key)?;
                    result(S_OK)
                }
                None => {
                    memory
                        .write_bytes(args.r8, &[0u8; KEY_BYTES])
                        .map_err(fault)?;
                    result(E_INVALIDARG)
                }
            }
        }
        "GetValue" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 || args.r8 == 0 {
                return result(E_POINTER);
            }
            let key = read_key(memory, args.rdx)?;
            let found = with_store(state, canonical, |store| {
                store
                    .contents
                    .keyed
                    .iter()
                    .find(|(have, _)| *have == key)
                    .map(|(_, value)| value.clone())
            })?;
            answer_with_value(state, memory, args.r8, found)
        }
        "SetValue" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 || args.r8 == 0 {
                return result(E_POINTER);
            }
            let key = read_key(memory, args.rdx)?;
            let value = match guest::read_value(memory, args.r8)? {
                Ok(value) => value,
                Err(code) => return result(code),
            };
            // The reserved Format ID names the string-named storage; a keyed
            // property under it could not be serialized.
            if key.fmtid == NAMED_FORMAT_ID {
                return result(E_INVALIDARG);
            }
            result(with_store(state, canonical, |store| {
                set_property(store, Slot::Key(key), value)
            })?)
        }
        "Commit" => {
            let canonical = canonical_of(state, args.rcx)?;
            let read_only = with_store(state, canonical, |store| store.read_only())?;
            result(if read_only { STG_E_ACCESSDENIED } else { S_OK })
        }
        "IsPropertyWritable" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 {
                return result(E_POINTER);
            }
            read_key(memory, args.rdx)?;
            let read_only = with_store(state, canonical, |store| store.read_only())?;
            result(if read_only { S_FALSE } else { S_OK })
        }
        "GetNamedValue" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 || args.r8 == 0 {
                return result(E_POINTER);
            }
            let name = guest::read_wide(memory, args.rdx)?;
            if name.is_empty() {
                return result(E_INVALIDARG);
            }
            let found = with_store(state, canonical, |store| {
                store
                    .contents
                    .named
                    .iter()
                    .find(|(have, _)| *have == name)
                    .map(|(_, value)| value.clone())
            })?;
            answer_with_value(state, memory, args.r8, found)
        }
        "SetNamedValue" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 || args.r8 == 0 {
                return result(E_POINTER);
            }
            let name = guest::read_wide(memory, args.rdx)?;
            let value = match guest::read_value(memory, args.r8)? {
                Ok(value) => value,
                Err(code) => return result(code),
            };
            if name.is_empty() {
                return result(E_INVALIDARG);
            }
            result(with_store(state, canonical, |store| {
                set_property(store, Slot::Name(name), value)
            })?)
        }
        "GetNameCount" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 {
                return result(E_POINTER);
            }
            let count = with_store(state, canonical, |store| store.contents.named.len() as u32)?;
            memory.write_u32(args.rdx, count).map_err(fault)?;
            result(S_OK)
        }
        "GetNameAt" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.r8 == 0 {
                return result(E_POINTER);
            }
            memory.write_u64(args.r8, 0).map_err(fault)?;
            let index = args.rdx as u32 as usize;
            let name = with_store(state, canonical, |store| {
                store
                    .contents
                    .named
                    .get(index)
                    .map(|(name, _)| name.clone())
            })?;
            let Some(name) = name else {
                return result(E_INVALIDARG);
            };
            let text = oleauto::alloc_bstr_units(state, memory, &name)?;
            if text == 0 {
                return result(E_OUTOFMEMORY);
            }
            memory.write_u64(args.r8, text).map_err(fault)?;
            result(S_OK)
        }
        "SetFlags" => {
            let canonical = canonical_of(state, args.rcx)?;
            let flags = args.rdx as u32;
            if flags & !FPSPS_KNOWN != 0 {
                return result(E_INVALIDARG);
            }
            with_store(state, canonical, |store| store.flags = flags)?;
            result(S_OK)
        }
        "SetPropertyStorage" => {
            let canonical = canonical_of(state, args.rcx)?;
            let size = args.r8 as u32 as usize;
            if args.rdx == 0 || size == 0 {
                return result(E_INVALIDARG);
            }
            if size > MAX_BYTES {
                return result(E_OUTOFMEMORY);
            }
            if with_store(state, canonical, |store| store.read_only())? {
                return result(STG_E_ACCESSDENIED);
            }
            let mut buffer = vec![0u8; size];
            memory.read_bytes(args.rdx, &mut buffer).map_err(fault)?;
            match serialization::decode(&buffer) {
                Ok(contents) => {
                    with_store(state, canonical, |store| store.contents = contents)?;
                    result(S_OK)
                }
                Err(error) => result(decode_failure(&error)),
            }
        }
        "GetPropertyStorage" => {
            let canonical = canonical_of(state, args.rcx)?;
            if args.rdx == 0 || args.r8 == 0 {
                return result(E_POINTER);
            }
            memory.write_u64(args.rdx, 0).map_err(fault)?;
            memory.write_u32(args.r8, 0).map_err(fault)?;
            let contents = with_store(state, canonical, |store| store.contents.clone())?;
            let bytes = match serialization::encode_store(&contents) {
                Ok(bytes) => bytes,
                Err(EncodeError::TooLarge) => return result(E_OUTOFMEMORY),
                Err(EncodeError::Invalid(_)) => return result(E_INVALIDARG),
            };
            let Some(pointer) = guest::alloc_task_block(state, memory, &bytes)? else {
                return result(E_OUTOFMEMORY);
            };
            memory.write_u64(args.rdx, pointer).map_err(fault)?;
            memory
                .write_u32(args.r8, bytes.len() as u32)
                .map_err(fault)?;
            result(S_OK)
        }
        _ => Err(NOT_MODELLED),
    }
}

/// Register the hidden vtable methods used only by stores Xenora creates.
pub(crate) fn register_object_methods(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    for &name in ALL_METHODS {
        let state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            name,
            ServiceStatus::Partial,
            move |args, _, memory| dispatch(&state, name, args, memory),
        );
    }
    let trampolines = registry.dynamic_trampolines();
    let mut methods = BTreeMap::new();
    for &name in ALL_METHODS {
        if let Some(index) = registry.service_index(MODULE, name) {
            methods.insert(name, trampolines.expose(index));
        }
    }
    guard(state).methods = Some(methods);
}
