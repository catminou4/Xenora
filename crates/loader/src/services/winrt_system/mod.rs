// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded process-local WinRT object identities and guest ABI dispatch.
mod asynchronous;
mod collections;
mod foundation;
mod gamepad;
mod json;
mod storage;
mod streams;

use super::{ServicesState, com, winrt};
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::{GuestMemory, MemoryError};
use asynchronous::{AsyncResult, async_action, async_deferred, async_operation, async_progress};
use collections::{iterator, map_iterator, map_view, property_set, vector_view};
use sha1::{Digest, Sha1};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    sync::{Arc, MutexGuard},
};

const MODULE: &str = "xenora_winrt_system.dll";
const MAX_OBJECTS: usize = 4096;
const S_OK: i32 = 0;
const E_POINTER: i32 = 0x80004003u32 as i32;
const E_NOINTERFACE: i32 = 0x80004002u32 as i32;
const E_INVALIDARG: i32 = 0x80070057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007000eu32 as i32;
const E_NOTIMPL: i32 = 0x80004001u32 as i32;
const E_BOUNDS: i32 = 0x8000000bu32 as i32;
const RO_E_CLOSED: i32 = 0x80000013u32 as i32;
const IID_UNKNOWN: [u8; 16] = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_INSPECTABLE: [u8; 16] = guid(
    0xaf86e2e0,
    0xb12d,
    0x4c6a,
    [0x9c, 0x5a, 0xd7, 0xaa, 0x65, 0x10, 0x1e, 0x90],
);
const IID_WEAK: [u8; 16] = guid(0x37, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_WEAK_SOURCE: [u8; 16] = guid(0x38, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

type Outcome<T> = Result<T, ExitReason>;
type Method = fn(&Arc<ServicesState>, &Win64Args, &mut CpuState, &mut GuestMemory) -> Outcome<i32>;
#[derive(Clone, Copy)]
struct Interface {
    iid: [u8; 16],
    methods: &'static [(&'static str, Method)],
}
struct Object {
    refs: u32,
    class: &'static str,
    interfaces: BTreeMap<[u8; 16], u64>,
    primary: u64,
    base: u64,
    payload: Box<dyn Any + Send + Sync>,
    owned: Vec<u64>,
    serial: u64,
}
#[derive(Default)]
pub(crate) struct System {
    methods: BTreeMap<&'static str, u64>,
    aliases: BTreeMap<u64, u64>,
    objects: BTreeMap<u64, Object>,
    heap: Option<u64>,
    serial: u64,
    gamepad: gamepad::State,
    app_data: Option<u64>,
    pending_releases: VecDeque<u64>,
}
impl System {
    fn object(&self, this: u64) -> Option<&Object> {
        self.objects.get(self.aliases.get(&this)?)
    }
    fn object_mut(&mut self, this: u64) -> Option<&mut Object> {
        self.objects.get_mut(self.aliases.get(&this)?)
    }
    fn get<T: Any>(&self, this: u64) -> Option<&T> {
        self.object(this)?.payload.downcast_ref()
    }
    fn get_mut<T: Any>(&mut self, this: u64) -> Option<&mut T> {
        self.object_mut(this)?.payload.downcast_mut()
    }
    fn own(&mut self, this: u64, values: Vec<u64>) {
        if let Some(obj) = self.object_mut(this) {
            obj.owned = values;
        }
    }
}
fn lock(state: &ServicesState) -> MutexGuard<'_, System> {
    state.winrt_system.lock().expect("WinRT object state")
}
fn fault(e: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(e)
}
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}
fn iid(s: &str) -> [u8; 16] {
    let s = s.trim_matches(['{', '}']).replace('-', "");
    let mut x = [0; 16];
    if s.len() != 32 {
        return x;
    }
    for (n, pair) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let Ok(pair) = std::str::from_utf8(pair) else {
            return [0; 16];
        };
        let Ok(v) = u8::from_str_radix(pair, 16) else {
            return [0; 16];
        };
        x[n] = v;
    }
    x[..4].reverse();
    x[4..6].reverse();
    x[6..8].reverse();
    x
}
// Public WinRT parameterized-interface signature algorithm (UUID v5, namespace
// 11f47ad5-7b73-42c0-abae-878b1e16adee; network byte order while hashing).
fn parameterized_iid(generic: &str, args: &[&str]) -> [u8; 16] {
    let mut hash = Sha1::new();
    hash.update([
        0x11, 0xf4, 0x7a, 0xd5, 0x7b, 0x73, 0x42, 0xc0, 0xab, 0xae, 0x87, 0x8b, 0x1e, 0x16, 0xad,
        0xee,
    ]);
    let signature = format!(
        "pinterface({{{}}};{})",
        generic.trim_matches(['{', '}']).to_ascii_lowercase(),
        args.join(";")
    );
    hash.update(signature.as_bytes());
    let digest = hash.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    id[..4].reverse();
    id[4..6].reverse();
    id[6..8].reverse();
    id
}
fn write_out(memory: &mut GuestMemory, address: u64, value: u64) -> Outcome<i32> {
    if address == 0 {
        return Ok(E_POINTER);
    }
    memory.write_u64(address, value).map_err(fault)?;
    Ok(S_OK)
}
fn hstring(state: &ServicesState, memory: &mut GuestMemory, value: &str) -> Result<u64, i32> {
    winrt::create_owned_hstring(state, memory, &value.encode_utf16().collect::<Vec<_>>())
        .ok_or(E_OUTOFMEMORY)
}
fn string(state: &ServicesState, memory: &GuestMemory, value: u64) -> Result<String, i32> {
    String::from_utf16(&winrt::units_of(state, memory, value)?).map_err(|_| E_INVALIDARG)
}
const UNKNOWN_SLOTS: &[&str] = &["QueryInterface", "AddRef", "Release"];
const INSPECTABLE_SLOTS: &[&str] = &["GetIids", "GetRuntimeClassName", "GetTrustLevel"];
const WEAK_SOURCE_SLOTS: &[(&str, Method)] = &[("GetWeakReference", get_weak)];
const WEAK_SLOTS: &[(&str, Method)] = &[("ResolveWeakReference", resolve_weak)];
fn create(
    state: &ServicesState,
    memory: &mut GuestMemory,
    class: &'static str,
    interfaces: &[Interface],
    payload: impl Any + Send + Sync,
) -> Result<u64, i32> {
    if interfaces.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut rt = lock(state);
    if rt.objects.len() >= MAX_OBJECTS {
        return Err(E_OUTOFMEMORY);
    }
    let weak = interfaces[0].iid == IID_WEAK;
    let mut specs: Vec<_> = interfaces
        .iter()
        .map(|i| (i.iid, i.methods, true))
        .collect();
    if weak {
        specs[0].2 = false;
    } else {
        specs.push((IID_WEAK_SOURCE, WEAK_SOURCE_SLOTS, false));
    }
    let mut tables = Vec::new();
    let mut bytes = specs.len() * 8;
    for (_, methods, inspectable) in &specs {
        let names = UNKNOWN_SLOTS
            .iter()
            .copied()
            .chain(INSPECTABLE_SLOTS.iter().copied().filter(|_| *inspectable))
            .chain(methods.iter().map(|(name, _)| *name));
        let table: Vec<_> = names
            .map(|name| rt.methods.get(name).copied().ok_or(E_NOTIMPL))
            .collect::<Result<_, _>>()?;
        tables.push((bytes, table));
        bytes += tables.last().ok_or(E_INVALIDARG)?.1.len() * 8;
    }
    let heap = match rt.heap.filter(|h| memory.has_heap(*h)) {
        Some(h) => h,
        None => {
            let h = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
            rt.heap = Some(h);
            h
        }
    };
    let base = memory
        .map_heap_allocation(heap, bytes)
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut image = vec![0; bytes];
    let mut ids = BTreeMap::new();
    for (n, ((id, _, _), (offset, table))) in specs.iter().zip(tables.iter()).enumerate() {
        let alias = base + (n * 8) as u64;
        ids.insert(*id, alias);
        image[n * 8..n * 8 + 8].copy_from_slice(&(base + *offset as u64).to_le_bytes());
        for (slot, address) in table.iter().enumerate() {
            let p = offset + slot * 8;
            image[p..p + 8].copy_from_slice(&address.to_le_bytes());
        }
    }
    if memory.write_bytes(base, &image).is_err() {
        memory.release_heap_allocation(heap, base);
        return Err(E_OUTOFMEMORY);
    }
    let serial = rt.serial.checked_add(1).ok_or(E_OUTOFMEMORY)?;
    rt.serial = serial;
    for alias in ids.values() {
        rt.aliases.insert(*alias, base);
    }
    rt.objects.insert(
        base,
        Object {
            refs: 1,
            class,
            interfaces: ids,
            primary: base,
            base,
            payload: Box::new(payload),
            owned: Vec::new(),
            serial,
        },
    );
    Ok(base)
}
pub(super) fn query(state: &ServicesState, this: u64, id: [u8; 16]) -> Option<u64> {
    let mut rt = lock(state);
    let object = rt.object_mut(this)?;
    let address = if id == IID_UNKNOWN
        || (id == IID_INSPECTABLE && !object.interfaces.contains_key(&IID_WEAK))
    {
        object.primary
    } else {
        *object.interfaces.get(&id)?
    };
    object.refs = object.refs.checked_add(1)?;
    Some(address)
}
fn payload<T: Any + Clone>(state: &ServicesState, this: u64) -> Option<T> {
    lock(state).get::<T>(this).cloned()
}
pub(super) fn addref(state: &ServicesState, this: u64) -> Option<u32> {
    let mut rt = lock(state);
    let Some(obj) = rt.object_mut(this) else {
        drop(rt);
        return super::com_ext::addref_object(state, this)
            .ok()
            .filter(|ok| *ok)
            .map(|_| 1);
    };
    obj.refs = obj.refs.checked_add(1)?;
    Some(obj.refs)
}
pub(super) fn release(state: &ServicesState, memory: &mut GuestMemory, this: u64) -> Outcome<u32> {
    let mut pending = vec![this];
    let mut result = 0;
    while let Some(pointer) = pending.pop() {
        let mut rt = lock(state);
        let Some(key) = rt.aliases.get(&pointer).copied() else {
            drop(rt);
            if pointer != 0
                && let Some(refs) = super::com_ext::release_known_object(state, memory, pointer)?
                && pointer == this
            {
                result = refs;
            }
            continue;
        };
        let Some(object) = rt.objects.get_mut(&key) else {
            continue;
        };
        object.refs -= 1;
        let refs = object.refs;
        if pointer == this {
            result = refs;
        }
        if refs != 0 {
            continue;
        }
        let Some(mut object) = rt.objects.remove(&key) else {
            continue;
        };
        for alias in object.interfaces.values() {
            rt.aliases.remove(alias);
        }
        if let Some(heap) = rt.heap {
            memory.release_heap_allocation(heap, object.base);
        }
        rt.pending_releases
            .extend(collections::destroy_handlers(&mut object));
        let handler = asynchronous::destroy_handler(&mut rt, &mut object);
        if handler != 0 {
            rt.pending_releases.push_back(handler);
        }
        pending.extend(object.owned);
    }
    Ok(result)
}
struct Weak {
    target: u64,
    serial: u64,
}
fn get_weak(
    state: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let weak = {
        let rt = lock(state);
        let Some(obj) = rt.object(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        Weak {
            target: obj.primary,
            serial: obj.serial,
        }
    };
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    match create(
        state,
        m,
        "",
        &[Interface {
            iid: IID_WEAK,
            methods: WEAK_SLOTS,
        }],
        weak,
    ) {
        Ok(p) => write_out(m, a.rdx, p),
        Err(e) => Ok(e),
    }
}
fn resolve_weak(
    state: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.r8 == 0 || a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let mut id = [0; 16];
    m.read_bytes(a.rdx, &mut id).map_err(fault)?;
    let mut rt = lock(state);
    let Some(w) = rt.get::<Weak>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let (target, serial) = (w.target, w.serial);
    let Some(obj) = rt.object_mut(target).filter(|o| o.serial == serial) else {
        return write_out(m, a.r8, 0);
    };
    let p = if id == IID_UNKNOWN || id == IID_INSPECTABLE {
        obj.primary
    } else {
        let Some(p) = obj.interfaces.get(&id) else {
            m.write_u64(a.r8, 0).map_err(fault)?;
            return Ok(E_NOINTERFACE);
        };
        *p
    };
    let Some(refs) = obj.refs.checked_add(1) else {
        return Ok(E_OUTOFMEMORY);
    };
    m.write_u64(a.r8, p).map_err(fault)?;
    obj.refs = refs;
    Ok(S_OK)
}
fn expose(registry: &ImportRegistry, state: &ServicesState, name: &'static str) {
    if let Some(index) = registry.service_index(MODULE, name) {
        let address = registry.dynamic_trampolines().expose(index);
        lock(state).methods.insert(name, address);
    }
}
fn register_methods(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    interfaces: &[Interface],
) {
    for interface in interfaces {
        for &(name, method) in interface.methods {
            if lock(state).methods.contains_key(name) {
                continue;
            }
            let shared = Arc::clone(state);
            registry.register_with_status(
                MODULE,
                name,
                ServiceStatus::Partial,
                move |args, cpu, m| method(&shared, args, cpu, m).map(|v| v as u32 as u64),
            );
            expose(registry, state, name);
        }
    }
}
fn register_callback(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    name: &'static str,
    start: fn(&Arc<ServicesState>, &Win64Args, &mut GuestMemory) -> Outcome<CallbackStart>,
) {
    let shared = Arc::clone(state);
    registry.register_callback_task(MODULE, name, ServiceStatus::Partial, move |a, _, m, _| {
        let started = start(&shared, a, m)?;
        cleanup_start(Arc::clone(&shared), started, m)
    });
    expose(registry, state, name);
}
fn delegate_method(m: &GuestMemory, handler: u64, slot: usize) -> Outcome<u64> {
    let table = m.read_u64(handler).map_err(fault)?;
    let address = table
        .checked_add(slot as u64 * 8)
        .ok_or(ExitReason::MemoryFault(MemoryError::Overflow))?;
    m.read_u64(address).map_err(fault)
}
struct Sequence {
    calls: VecDeque<(u64, [u64; 4])>,
    result: u64,
}
impl CallbackTask for Sequence {
    fn resume(&mut self, _: u64, _: u64, _: &mut GuestMemory) -> Outcome<CallbackStep> {
        Ok(match self.calls.pop_front() {
            Some((entry, args)) => CallbackStep::Call { entry, args },
            None => CallbackStep::Return(self.result),
        })
    }
}
fn callback_sequence(calls: Vec<(u64, Vec<u64>)>, result: u64) -> CallbackStart {
    let mut calls: VecDeque<_> = calls
        .into_iter()
        .map(|(entry, args)| {
            let mut regs = [0; 4];
            for (dst, src) in regs.iter_mut().zip(args) {
                *dst = src;
            }
            (entry, regs)
        })
        .collect();
    match calls.pop_front() {
        Some((entry, args)) => CallbackStart::Call {
            task: Box::new(Sequence { calls, result }),
            entry,
            args,
        },
        None => CallbackStart::Return(result),
    }
}
// Internal releases cannot call guest code while holding the registry mutex.
// Callback-capable entry points drain retained delegates after the operation's
// own task completes, including recursively destroyed child objects.
struct CleanupTask {
    state: Arc<ServicesState>,
    inner: Option<Box<dyn CallbackTask>>,
    result: u64,
}
impl CleanupTask {
    fn drain(&self, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        let next = lock(&self.state).pending_releases.pop_front();
        match next {
            Some(handler) => Ok(CallbackStep::Call {
                entry: delegate_method(m, handler, 2)?,
                args: [handler, 0, 0, 0],
            }),
            None => Ok(CallbackStep::Return(self.result)),
        }
    }
}
impl CallbackTask for CleanupTask {
    fn resume(&mut self, result: u64, teb: u64, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        if let Some(inner) = self.inner.as_mut() {
            match inner.resume(result, teb, m)? {
                call @ CallbackStep::Call { .. } => return Ok(call),
                CallbackStep::Return(value) => {
                    self.result = value;
                    self.inner = None;
                }
            }
        }
        self.drain(m)
    }
}
fn cleanup_start(
    state: Arc<ServicesState>,
    start: CallbackStart,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    match start {
        CallbackStart::Call { entry, args, task } => Ok(CallbackStart::Call {
            entry,
            args,
            task: Box::new(CleanupTask {
                state,
                inner: Some(task),
                result: 0,
            }),
        }),
        CallbackStart::Return(result) => {
            let task = CleanupTask {
                state,
                inner: None,
                result,
            };
            Ok(match task.drain(m)? {
                CallbackStep::Return(value) => CallbackStart::Return(value),
                CallbackStep::Call { entry, args } => CallbackStart::Call {
                    entry,
                    args,
                    task: Box::new(task),
                },
            })
        }
    }
}
fn common(state: &ServicesState, name: &str, a: &Win64Args, m: &mut GuestMemory) -> Outcome<u64> {
    let hr = match name {
        "QueryInterface" => {
            if a.rdx == 0 || a.r8 == 0 {
                return Ok(E_POINTER as u32 as u64);
            }
            let mut id = [0; 16];
            m.read_bytes(a.rdx, &mut id).map_err(fault)?;
            m.write_u64(a.r8, 0).map_err(fault)?;
            match query(state, a.rcx, id) {
                Some(p) => write_out(m, a.r8, p)?,
                None => E_NOINTERFACE,
            }
        }
        "AddRef" => return Ok(addref(state, a.rcx).unwrap_or(0) as u64),
        "Release" => return release(state, m, a.rcx).map(u64::from),
        "GetIids" => {
            if a.rdx == 0 || a.r8 == 0 {
                return Ok(E_POINTER as u32 as u64);
            }
            let ids = {
                let rt = lock(state);
                let Some(o) = rt.object(a.rcx) else {
                    return Ok(E_INVALIDARG as u32 as u64);
                };
                o.interfaces
                    .keys()
                    .filter(|i| **i != IID_WEAK_SOURCE)
                    .copied()
                    .collect::<Vec<_>>()
            };
            m.write_u32(a.rdx, 0).map_err(fault)?;
            m.write_u64(a.r8, 0).map_err(fault)?;
            let Some(heap) = com::task_heap(state, m) else {
                return Ok(E_OUTOFMEMORY as u32 as u64);
            };
            let p = m
                .map_heap_allocation(heap, (ids.len() * 16).max(1))
                .map_err(fault)?;
            for (n, id) in ids.iter().enumerate() {
                m.write_bytes(p + n as u64 * 16, id).map_err(fault)?;
            }
            m.write_u32(a.rdx, ids.len() as u32).map_err(fault)?;
            write_out(m, a.r8, p)?
        }
        "GetRuntimeClassName" => {
            let class = {
                let rt = lock(state);
                let Some(o) = rt.object(a.rcx) else {
                    return Ok(E_INVALIDARG as u32 as u64);
                };
                o.class
            };
            if a.rdx == 0 {
                E_POINTER
            } else {
                match hstring(state, m, class) {
                    Ok(s) => write_out(m, a.rdx, s)?,
                    Err(e) => e,
                }
            }
        }
        "GetTrustLevel" => {
            if a.rdx == 0 {
                E_POINTER
            } else {
                m.write_u32(a.rdx, 0).map_err(fault)?;
                S_OK
            }
        }
        _ => E_NOTIMPL,
    };
    Ok(hr as u32 as u64)
}
pub(super) fn register_object_methods(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_callback(registry, state, "Release", release_callback);
    for &name in UNKNOWN_SLOTS.iter().chain(INSPECTABLE_SLOTS) {
        if name == "Release" {
            continue;
        }
        let shared = Arc::clone(state);
        registry.register_with_status(MODULE, name, ServiceStatus::Partial, move |a, _, m| {
            common(&shared, name, a, m)
        });
        expose(registry, state, name);
    }
    register_methods(
        registry,
        state,
        &[
            Interface {
                iid: IID_WEAK,
                methods: WEAK_SLOTS,
            },
            Interface {
                iid: IID_WEAK_SOURCE,
                methods: WEAK_SOURCE_SLOTS,
            },
        ],
    );
    register_methods(registry, state, &[factory_interface()]);
    asynchronous::register(registry, state);
    collections::register(registry, state);
    foundation::register(registry, state);
    json::register(registry, state);
    gamepad::register(registry, state);
    storage::register(registry, state);
    streams::register(registry, state);
}
pub(super) fn factory(
    state: &ServicesState,
    memory: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    foundation::factory(state, memory, name)
        .or_else(|| json::factory(state, memory, name))
        .or_else(|| gamepad::factory(state, memory, name))
        .or_else(|| storage::factory(state, memory, name))
        .or_else(|| streams::factory(state, memory, name))
}
pub(super) fn activate(
    state: &ServicesState,
    memory: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    foundation::activate(state, memory, name)
        .or_else(|| json::activate(state, memory, name))
        .or_else(|| gamepad::activate(state, memory, name))
        .or_else(|| storage::activate(state, memory, name))
        .or_else(|| streams::activate(state, memory, name))
}

fn release_callback(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    Ok(CallbackStart::Return(release(s, m, a.rcx)? as u64))
}
fn factory_interface() -> Interface {
    Interface {
        iid: guid(0x35, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]),
        methods: &[("SystemActivateInstance", activate_instance)],
    }
}
fn activate_instance(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let class = {
        let rt = lock(s);
        let Some(o) = rt.object(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        o.class
    };
    match activate(s, m, class) {
        Some(Ok(p)) => write_out(m, a.rdx, p),
        Some(Err(e)) => Ok(e),
        None => Ok(E_NOTIMPL),
    }
}

/// Record a connection transition from the existing host controller state.
pub(super) fn gamepad_changed(state: &ServicesState, slot: u32, connected: bool) {
    gamepad::host_changed(state, slot, connected);
}
