// SPDX-License-Identifier: GPL-3.0-or-later
//! Process-local collections with parameterized identities.
use super::*;
const VIEW: &str = "bbe1fa4c-b0e3-4583-baef-1f1b2e483e56";
const ITERABLE: &str = "faa585ea-6214-4217-afda-7f46de5869b3";
const ITERATOR: &str = "6a79e863-4300-459a-9966-cbb660963ee1";
const MAP: &str = "3c2925fe-8519-45c1-aa79-197b6718c1c1";
const MAP_VIEW: &str = "e480ce40-a338-4ada-adcf-272272e48cb9";
const PAIR: &str = "02b51929-c1c4-4a7e-8940-0312b5c18500";
const OBSERVABLE: &str = "65df2bf5-bf39-41b5-aEbc-5a9d865e472b";
const CHANGED: &str = "9939f4df-050a-4c0f-aa60-77075f9c4777";
const MAX_ITEMS: usize = 4096;
const VIEW_METHODS: &[(&str, Method)] = &[
    ("VectorViewGetAt", get_at),
    ("VectorViewSize", size),
    ("VectorViewIndexOf", index_of),
    ("VectorViewGetMany", get_many),
];
const FIRST_METHODS: &[(&str, Method)] = &[("CollectionFirst", unused)];
const ITERATOR_METHODS: &[(&str, Method)] = &[
    ("IteratorCurrent", current),
    ("IteratorHasCurrent", has_current),
    ("IteratorMoveNext", move_next),
    ("IteratorGetMany", iter_many),
];
const MAP_METHODS: &[(&str, Method)] = &[
    ("CollectionLookup", unused),
    ("CollectionMapSize", map_size),
    ("CollectionHasKey", has_key),
    ("CollectionMapGetView", unused),
    ("CollectionInsert", unused),
    ("CollectionRemove", unused),
    ("CollectionClear", unused),
];
const MAP_VIEW_METHODS: &[(&str, Method)] = &[
    ("CollectionLookup", unused),
    ("CollectionMapSize", map_size),
    ("CollectionHasKey", has_key),
    ("CollectionMapSplit", split),
];
const PAIR_METHODS: &[(&str, Method)] =
    &[("CollectionPairKey", key), ("CollectionPairValue", unused)];
const OBS_METHODS: &[(&str, Method)] = &[
    ("CollectionAddChanged", unused),
    ("CollectionRemoveChanged", unused),
];
const CHANGED_METHODS: &[(&str, Method)] = &[
    ("CollectionChange", change),
    ("CollectionChangedKey", changed_key),
];
#[derive(Clone)]
struct Vector {
    sig: String,
    values: Vec<u64>,
    cursor: usize,
}
#[derive(Clone)]
struct Map {
    sig: String,
    values: BTreeMap<String, u64>,
    handlers: BTreeMap<i64, u64>,
    next: i64,
}
#[derive(Clone)]
struct Pair {
    key: String,
    value: u64,
}
#[derive(Clone)]
struct ExternalValue {
    pointer: u64,
    retained: bool,
}
#[derive(Clone)]
struct Changed {
    key: String,
    change: u32,
}
fn unused(
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    Ok(E_NOTIMPL)
}
fn pair_sig(sig: &str) -> String {
    format!("pinterface({{{PAIR}}};string;{sig})")
}
fn discard(
    s: &ServicesState,
    m: &mut GuestMemory,
    values: impl IntoIterator<Item = u64>,
) -> Result<(), i32> {
    for p in values {
        release(s, m, p).map_err(|_| E_INVALIDARG)?;
    }
    Ok(())
}
fn retain_all(
    s: &ServicesState,
    m: &mut GuestMemory,
    values: impl IntoIterator<Item = u64>,
) -> Outcome<i32> {
    let mut retained = Vec::new();
    for p in values {
        if p != 0 && addref(s, p).is_none() {
            for p in retained {
                release(s, m, p)?;
            }
            return Ok(E_INVALIDARG);
        }
        retained.push(p);
    }
    Ok(S_OK)
}
fn create_owned(
    state: &ServicesState,
    m: &mut GuestMemory,
    class: &'static str,
    interfaces: &[Interface],
    p: impl Any + Send + Sync,
    owned: Vec<u64>,
) -> Result<u64, i32> {
    let obj = match create(state, m, class, interfaces, p) {
        Ok(obj) => obj,
        Err(e) => {
            discard(state, m, owned)?;
            return Err(e);
        }
    };
    lock(state).own(obj, owned);
    Ok(obj)
}
pub(super) fn vector_view(
    s: &ServicesState,
    m: &mut GuestMemory,
    sig: &str,
    values: Vec<u64>,
) -> Result<u64, i32> {
    if values.len() > MAX_ITEMS {
        discard(s, m, values)?;
        return Err(E_OUTOFMEMORY);
    }
    create_owned(
        s,
        m,
        "",
        &[
            Interface {
                iid: parameterized_iid(VIEW, &[sig]),
                methods: VIEW_METHODS,
            },
            Interface {
                iid: parameterized_iid(ITERABLE, &[sig]),
                methods: FIRST_METHODS,
            },
        ],
        Vector {
            sig: sig.into(),
            values: values.clone(),
            cursor: 0,
        },
        values,
    )
}
pub(super) fn iterator(
    s: &ServicesState,
    m: &mut GuestMemory,
    sig: &str,
    values: Vec<u64>,
) -> Result<u64, i32> {
    if values.len() > MAX_ITEMS {
        discard(s, m, values)?;
        return Err(E_OUTOFMEMORY);
    }
    create_owned(
        s,
        m,
        "",
        &[Interface {
            iid: parameterized_iid(ITERATOR, &[sig]),
            methods: ITERATOR_METHODS,
        }],
        Vector {
            sig: sig.into(),
            values: values.clone(),
            cursor: 0,
        },
        values,
    )
}
pub(super) fn map_view(
    s: &ServicesState,
    m: &mut GuestMemory,
    sig: &str,
    entries: Vec<(String, u64)>,
) -> Result<u64, i32> {
    if entries.len() > MAX_ITEMS {
        discard(s, m, entries.into_iter().map(|(_, p)| p))?;
        return Err(E_OUTOFMEMORY);
    }
    let owned = entries.iter().map(|(_, v)| *v).collect();
    create_owned(
        s,
        m,
        "",
        &[
            Interface {
                iid: parameterized_iid(MAP_VIEW, &["string", sig]),
                methods: MAP_VIEW_METHODS,
            },
            Interface {
                iid: parameterized_iid(ITERABLE, &[&pair_sig(sig)]),
                methods: FIRST_METHODS,
            },
        ],
        Map {
            sig: sig.into(),
            values: entries.into_iter().collect(),
            handlers: BTreeMap::new(),
            next: 1,
        },
        owned,
    )
}
pub(super) fn map_iterator(
    s: &ServicesState,
    m: &mut GuestMemory,
    sig: &str,
    entries: Vec<(String, u64)>,
) -> Result<u64, i32> {
    if entries.len() > MAX_ITEMS {
        discard(s, m, entries.into_iter().map(|(_, p)| p))?;
        return Err(E_OUTOFMEMORY);
    }
    let mut pairs = Vec::new();
    let mut entries = entries.into_iter();
    while let Some((key, value)) = entries.next() {
        let p = match create_owned(
            s,
            m,
            "",
            &[Interface {
                iid: parameterized_iid(PAIR, &["string", sig]),
                methods: PAIR_METHODS,
            }],
            Pair { key, value },
            vec![value],
        ) {
            Ok(p) => p,
            Err(e) => {
                discard(s, m, pairs)?;
                discard(s, m, entries.map(|(_, p)| p))?;
                return Err(e);
            }
        };
        pairs.push(p);
    }
    iterator(s, m, &pair_sig(sig), pairs)
}
pub(super) fn property_set(s: &ServicesState, m: &mut GuestMemory) -> Result<u64, i32> {
    let sig = "cinterface(IInspectable)";
    create(
        s,
        m,
        "Windows.Foundation.Collections.PropertySet",
        &[
            Interface {
                iid: iid("8a43ed9f-f4e6-4421-acf9-1dab2986820c"),
                methods: &[],
            },
            Interface {
                iid: parameterized_iid(MAP, &["string", sig]),
                methods: MAP_METHODS,
            },
            Interface {
                iid: parameterized_iid(OBSERVABLE, &["string", sig]),
                methods: OBS_METHODS,
            },
            Interface {
                iid: parameterized_iid(ITERABLE, &[&pair_sig(sig)]),
                methods: FIRST_METHODS,
            },
        ],
        Map {
            sig: sig.into(),
            values: BTreeMap::new(),
            handlers: BTreeMap::new(),
            next: 1,
        },
    )
}
fn out_object(s: &ServicesState, m: &mut GuestMemory, out: u64, p: u64) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_POINTER);
    }
    m.write_u64(out, 0).map_err(fault)?;
    if p != 0 && addref(s, p).is_none() {
        return Ok(E_INVALIDARG);
    }
    if let Err(e) = m.write_u64(out, p) {
        release(s, m, p)?;
        return Err(fault(e));
    }
    Ok(S_OK)
}
fn get_at(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let v = {
        let rt = lock(s);
        let Some(obj) = rt.get::<Vector>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        obj.values.get(a.rdx as u32 as usize).copied()
    };
    match v {
        Some(p) => out_object(s, m, a.r8, p),
        None => Ok(E_BOUNDS),
    }
}
fn size(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let rt = lock(s);
    let Some(v) = rt.get::<Vector>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    m.write_u32(a.rdx, v.values.len() as u32).map_err(fault)?;
    Ok(S_OK)
}
fn index_of(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.r8 == 0 || a.r9 == 0 {
        return Ok(E_POINTER);
    }
    let rt = lock(s);
    let Some(v) = rt.get::<Vector>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let key = rt.aliases.get(&a.rdx);
    let n = v
        .values
        .iter()
        .position(|v| *v == a.rdx || (key.is_some() && rt.aliases.get(v) == key));
    m.write_u32(a.r8, n.unwrap_or(0) as u32).map_err(fault)?;
    m.write_u8(a.r9, u8::from(n.is_some())).map_err(fault)?;
    Ok(S_OK)
}
fn many(
    s: &ServicesState,
    m: &mut GuestMemory,
    values: &[u64],
    capacity: u64,
    buffer: u64,
    count: u64,
) -> Outcome<i32> {
    if count == 0 || (capacity != 0 && buffer == 0) {
        return Ok(E_POINTER);
    }
    let n = values.len().min(capacity as u32 as usize);
    m.write_u32(count, 0).map_err(fault)?;
    let mut addresses = Vec::with_capacity(n);
    for i in 0..n {
        let addr = buffer
            .checked_add(i as u64 * 8)
            .ok_or(ExitReason::MemoryFault(MemoryError::Overflow))?;
        m.write_u64(addr, 0).map_err(fault)?;
        addresses.push(addr);
    }
    let hr = retain_all(s, m, values[..n].iter().copied())?;
    if hr != S_OK {
        return Ok(hr);
    }
    for (&address, &pointer) in addresses.iter().zip(&values[..n]) {
        if let Err(e) = m.write_u64(address, pointer) {
            for &p in &values[..n] {
                release(s, m, p)?;
            }
            return Err(fault(e));
        }
    }
    m.write_u32(count, n as u32).map_err(fault)?;
    Ok(S_OK)
}
fn get_many(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let Some(v) = payload::<Vector>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let start = a.rdx as u32 as usize;
    if start > v.values.len() {
        return Ok(E_BOUNDS);
    }
    let count = a.get(4, m).map_err(fault)?;
    many(s, m, &v.values[start..], a.r8, a.r9, count)
}
fn current(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let p = {
        let rt = lock(s);
        let Some(v) = rt.get::<Vector>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        v.values.get(v.cursor).copied()
    };
    match p {
        Some(p) => out_object(s, m, a.rdx, p),
        None => Ok(E_BOUNDS),
    }
}
fn has_current(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let rt = lock(s);
    let Some(v) = rt.get::<Vector>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    m.write_u8(a.rdx, u8::from(v.cursor < v.values.len()))
        .map_err(fault)?;
    Ok(S_OK)
}
fn move_next(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    {
        let mut rt = lock(s);
        let Some(v) = rt.get_mut::<Vector>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        v.cursor = (v.cursor + 1).min(v.values.len());
    }
    has_current(s, a, c, m)
}
fn iter_many(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let Some(v) = payload::<Vector>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let hr = many(s, m, &v.values[v.cursor..], a.rdx, a.r8, a.r9)?;
    if hr == S_OK
        && let Some(v) = lock(s).get_mut::<Vector>(a.rcx)
    {
        v.cursor = (v.cursor + a.rdx as u32 as usize).min(v.values.len());
    }
    Ok(hr)
}
fn first(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    m.write_u64(a.rdx, 0).map_err(fault)?;
    let p = if let Some(v) = payload::<Vector>(s, a.rcx) {
        let hr = retain_all(s, m, v.values.iter().copied())?;
        if hr != S_OK {
            return Ok(hr);
        }
        iterator(s, m, &v.sig, v.values)
    } else if let Some(v) = payload::<Map>(s, a.rcx) {
        let hr = retain_all(s, m, v.values.values().copied())?;
        if hr != S_OK {
            return Ok(hr);
        }
        map_iterator(s, m, &v.sig, v.values.into_iter().collect())
    } else {
        return Ok(E_INVALIDARG);
    };
    match p {
        Ok(p) => write_out(m, a.rdx, p),
        Err(e) => Ok(e),
    }
}
fn out_map_value(
    s: &ServicesState,
    m: &mut GuestMemory,
    out: u64,
    p: u64,
) -> Outcome<CallbackStart> {
    if out == 0 {
        return Ok(ret(E_POINTER));
    }
    m.write_u64(out, 0).map_err(fault)?;
    if let Some(external) = payload::<ExternalValue>(s, p) {
        let pointer = external.pointer;
        let entry = delegate_method(m, pointer, 1)?;
        m.write_u64(out, pointer).map_err(fault)?;
        return Ok(callback_sequence(vec![(entry, vec![pointer])], 0));
    }
    out_object(s, m, out, p).map(ret)
}
fn lookup(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let key = match string(s, m, a.rdx) {
        Ok(x) => x,
        Err(e) => return Ok(ret(e)),
    };
    let p = {
        let rt = lock(s);
        let Some(v) = rt.get::<Map>(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        v.values.get(&key).copied()
    };
    match p {
        Some(p) => out_map_value(s, m, a.r8, p),
        None => Ok(ret(E_BOUNDS)),
    }
}
fn map_size(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let rt = lock(s);
    let Some(v) = rt.get::<Map>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    m.write_u32(a.rdx, v.values.len() as u32).map_err(fault)?;
    Ok(S_OK)
}
fn has_key(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.r8 == 0 {
        return Ok(E_POINTER);
    }
    let key = match string(s, m, a.rdx) {
        Ok(x) => x,
        Err(e) => return Ok(e),
    };
    let rt = lock(s);
    let Some(v) = rt.get::<Map>(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    m.write_u8(a.r8, u8::from(v.values.contains_key(&key)))
        .map_err(fault)?;
    Ok(S_OK)
}
fn get_view(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    m.write_u64(a.rdx, 0).map_err(fault)?;
    let Some(v) = payload::<Map>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let hr = retain_all(s, m, v.values.values().copied())?;
    if hr != S_OK {
        return Ok(hr);
    }
    match map_view(s, m, &v.sig, v.values.into_iter().collect()) {
        Ok(p) => write_out(m, a.rdx, p),
        Err(e) => Ok(e),
    }
}
fn split(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let _ = s;
    if a.rdx == 0 || a.r8 == 0 {
        return Ok(E_POINTER);
    }
    m.write_u64(a.rdx, 0).map_err(fault)?;
    write_out(m, a.r8, 0)
}
fn key(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let Some(v) = payload::<Pair>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    match hstring(s, m, &v.key) {
        Ok(p) => write_out(m, a.rdx, p),
        Err(e) => Ok(e),
    }
}
fn value(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let Some(v) = payload::<Pair>(s, a.rcx) else {
        return Ok(ret(E_INVALIDARG));
    };
    out_map_value(s, m, a.rdx, v.value)
}
fn change(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let Some(v) = payload::<Changed>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    m.write_u32(a.rdx, v.change).map_err(fault)?;
    Ok(S_OK)
}
fn changed_key(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let Some(v) = payload::<Changed>(s, a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    match hstring(s, m, &v.key) {
        Ok(p) => write_out(m, a.rdx, p),
        Err(e) => Ok(e),
    }
}
fn ret(hr: i32) -> CallbackStart {
    CallbackStart::Return(hr as u32 as u64)
}
fn add_changed(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    if a.rdx == 0 || a.r8 == 0 {
        return Ok(ret(E_POINTER));
    }
    let add = delegate_method(m, a.rdx, 1)?;
    let mut rt = lock(s);
    let Some(v) = rt.get_mut::<Map>(a.rcx) else {
        return Ok(ret(E_INVALIDARG));
    };
    if v.handlers.len() >= MAX_ITEMS {
        return Ok(ret(E_OUTOFMEMORY));
    }
    let token = v.next;
    v.next += 1;
    m.write_u64(a.r8, token as u64).map_err(fault)?;
    v.handlers.insert(token, a.rdx);
    Ok(callback_sequence(vec![(add, vec![a.rdx])], 0))
}
fn remove_changed(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    let h = {
        let mut rt = lock(s);
        let Some(v) = rt.get_mut::<Map>(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        v.handlers.remove(&(a.rdx as i64))
    };
    match h {
        Some(h) => Ok(callback_sequence(
            vec![(delegate_method(m, h, 2)?, vec![h])],
            0,
        )),
        None => Ok(ret(S_OK)),
    }
}
struct Notify {
    state: Arc<ServicesState>,
    args: u64,
    remaining: VecDeque<i64>,
    sender: u64,
    handler: u64,
    phase: u8,
}
impl Notify {
    fn release_reservation(&mut self, m: &mut GuestMemory) -> Outcome<()> {
        let args = release(&self.state, m, std::mem::take(&mut self.args));
        let sender = release(&self.state, m, std::mem::take(&mut self.sender));
        args?;
        sender?;
        Ok(())
    }
    fn advance(&mut self, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        while let Some(token) = self.remaining.pop_front() {
            let handler = lock(&self.state)
                .get::<Map>(self.sender)
                .and_then(|map| map.handlers.get(&token).copied());
            if let Some(handler) = handler {
                self.handler = handler;
                self.phase = 1;
                return Ok(CallbackStep::Call {
                    entry: delegate_method(m, handler, 1)?,
                    args: [handler, 0, 0, 0],
                });
            }
        }
        if self.phase != 4 {
            self.phase = 4;
            self.release_reservation(m)?;
        }
        Ok(CallbackStep::Return(0))
    }
}
impl CallbackTask for Notify {
    fn resume(&mut self, _: u64, _: u64, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        match self.phase {
            1 => {
                self.phase = 2;
                Ok(CallbackStep::Call {
                    entry: delegate_method(m, self.handler, 3)?,
                    args: [self.handler, self.sender, self.args, 0],
                })
            }
            2 => {
                self.phase = 3;
                Ok(CallbackStep::Call {
                    entry: delegate_method(m, self.handler, 2)?,
                    args: [self.handler, 0, 0, 0],
                })
            }
            _ => self.advance(m),
        }
    }
}
fn reserve_notification(
    s: &Arc<ServicesState>,
    m: &mut GuestMemory,
    this: u64,
    key: String,
    change: u32,
) -> Outcome<Result<Option<Notify>, i32>> {
    let (sig, handlers) = {
        let rt = lock(s);
        let Some(v) = rt.get::<Map>(this) else {
            return Ok(Err(E_INVALIDARG));
        };
        (
            v.sig.clone(),
            v.handlers.keys().copied().collect::<VecDeque<_>>(),
        )
    };
    if handlers.is_empty() {
        return Ok(Ok(None));
    }
    let arg = match create(
        s,
        m,
        "",
        &[Interface {
            iid: parameterized_iid(CHANGED, &["string"]),
            methods: CHANGED_METHODS,
        }],
        Changed { key, change },
    ) {
        Ok(p) => p,
        Err(e) => return Ok(Err(e)),
    };
    let Some(sender) = query(s, this, parameterized_iid(OBSERVABLE, &["string", &sig])) else {
        release(s, m, arg)?;
        return Ok(Err(E_INVALIDARG));
    };
    Ok(Ok(Some(Notify {
        state: Arc::clone(s),
        args: arg,
        remaining: handlers,
        sender,
        handler: 0,
        phase: 0,
    })))
}
fn cancel_notification(task: Option<Notify>, m: &mut GuestMemory) -> Outcome<()> {
    if let Some(mut task) = task {
        task.release_reservation(m)?;
    }
    Ok(())
}
fn start_notification(task: Option<Notify>, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let Some(mut task) = task else {
        return Ok(ret(S_OK));
    };
    let step = match task.advance(m) {
        Ok(step) => step,
        Err(e) => {
            cancel_notification(Some(task), m)?;
            return Err(e);
        }
    };
    Ok(match step {
        CallbackStep::Return(value) => CallbackStart::Return(value),
        CallbackStep::Call { entry, args } => CallbackStart::Call {
            entry,
            args,
            task: Box::new(task),
        },
    })
}
fn insert_allowed(s: &ServicesState, this: u64, key: &str) -> i32 {
    let rt = lock(s);
    let Some(v) = rt.get::<Map>(this) else {
        return E_INVALIDARG;
    };
    if v.values.contains_key(key) || v.values.len() < MAX_ITEMS {
        S_OK
    } else {
        E_OUTOFMEMORY
    }
}
// `value` is an owned native object or an internal proxy. If ownership is
// transferred unsuccessfully this function releases that reference itself.
fn insert_owned(
    s: &Arc<ServicesState>,
    m: &mut GuestMemory,
    this: u64,
    key: String,
    value: u64,
    out: u64,
) -> Outcome<CallbackStart> {
    // A guest-defined AddRef may have re-entered the map. Derive both the
    // current existence and bounds again after that callback, and reserve
    // the event resources before touching map state or the replaced result.
    let replaced = {
        let rt = lock(s);
        match rt.get::<Map>(this) {
            Some(map) if map.values.contains_key(&key) => Ok(true),
            Some(map) if map.values.len() < MAX_ITEMS => Ok(false),
            Some(_) => Err(E_OUTOFMEMORY),
            None => Err(E_INVALIDARG),
        }
    };
    let replaced = match replaced {
        Ok(value) => value,
        Err(e) => {
            release(s, m, value)?;
            return Ok(ret(e));
        }
    };
    let notification =
        match reserve_notification(s, m, this, key.clone(), if replaced { 3 } else { 1 }) {
            Ok(Ok(task)) => task,
            Ok(Err(e)) => {
                release(s, m, value)?;
                return Ok(ret(e));
            }
            Err(e) => {
                release(s, m, value)?;
                return Err(e);
            }
        };
    if let Err(e) = m.write_u8(out, u8::from(replaced)) {
        let release_value = release(s, m, value);
        cancel_notification(notification, m)?;
        release_value?;
        return Err(fault(e));
    }
    let old = {
        let mut rt = lock(s);
        let Some(map) = rt.get_mut::<Map>(this) else {
            drop(rt);
            let release_value = release(s, m, value);
            cancel_notification(notification, m)?;
            release_value?;
            return Ok(ret(E_INVALIDARG));
        };
        let old = map.values.insert(key, value);
        let owned = map.values.values().copied().collect();
        rt.own(this, owned);
        old
    };
    if let Some(p) = old
        && let Err(e) = release(s, m, p)
    {
        cancel_notification(notification, m)?;
        return Err(e);
    }
    start_notification(notification, m)
}
struct InsertExternal {
    state: Arc<ServicesState>,
    map: u64,
    proxy: u64,
    key: Option<String>,
    out: u64,
    inner: Option<Box<dyn CallbackTask>>,
}
impl CallbackTask for InsertExternal {
    fn resume(&mut self, result: u64, teb: u64, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        if let Some(inner) = self.inner.as_mut() {
            return inner.resume(result, teb, m);
        }
        // The guest AddRef just returned. Arm the proxy's one retained
        // reference before attempting to commit the map mutation.
        if let Some(v) = lock(&self.state).get_mut::<ExternalValue>(self.proxy) {
            v.retained = true;
        }
        let Some(key) = self.key.take() else {
            return Ok(CallbackStep::Return(E_INVALIDARG as u32 as u64));
        };
        let start = insert_owned(&self.state, m, self.map, key, self.proxy, self.out);
        release(&self.state, m, self.map)?;
        match start? {
            CallbackStart::Return(value) => Ok(CallbackStep::Return(value)),
            CallbackStart::Call { entry, args, task } => {
                self.inner = Some(task);
                Ok(CallbackStep::Call { entry, args })
            }
        }
    }
}
fn insert(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    if a.r9 == 0 {
        return Ok(ret(E_POINTER));
    }
    let key = match string(s, m, a.rdx) {
        Ok(x) => x,
        Err(e) => return Ok(ret(e)),
    };
    let hr = insert_allowed(s, a.rcx, &key);
    if hr != S_OK {
        return Ok(ret(hr));
    }
    m.write_u8(a.r9, 0).map_err(fault)?;
    if a.r8 == 0 || addref(s, a.r8).is_some() {
        return insert_owned(s, m, a.rcx, key, a.r8, a.r9);
    }
    // A guest-defined IInspectable is represented by a proxy holding one
    // real guest reference. Snapshots and iterators retain the proxy; lookups
    // return the original ABI pointer and invoke its guest AddRef.
    let add = delegate_method(m, a.r8, 1)?;
    let drop_ref = delegate_method(m, a.r8, 2)?;
    if add == 0 || drop_ref == 0 {
        return Ok(ret(E_INVALIDARG));
    }
    if addref(s, a.rcx).is_none() {
        return Ok(ret(E_INVALIDARG));
    }
    let proxy = match create(
        s,
        m,
        "",
        &[Interface {
            iid: IID_INSPECTABLE,
            methods: &[],
        }],
        ExternalValue {
            pointer: a.r8,
            retained: false,
        },
    ) {
        Ok(p) => p,
        Err(e) => {
            release(s, m, a.rcx)?;
            return Ok(ret(e));
        }
    };
    Ok(CallbackStart::Call {
        entry: add,
        args: [a.r8, 0, 0, 0],
        task: Box::new(InsertExternal {
            state: Arc::clone(s),
            map: a.rcx,
            proxy,
            key: Some(key),
            out: a.r9,
            inner: None,
        }),
    })
}
fn remove(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let key = match string(s, m, a.rdx) {
        Ok(x) => x,
        Err(e) => return Ok(ret(e)),
    };
    {
        let rt = lock(s);
        let Some(map) = rt.get::<Map>(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        if !map.values.contains_key(&key) {
            return Ok(ret(E_BOUNDS));
        }
    }
    let notification = match reserve_notification(s, m, a.rcx, key.clone(), 2)? {
        Ok(task) => task,
        Err(e) => return Ok(ret(e)),
    };
    let old = {
        let mut rt = lock(s);
        let Some(map) = rt.get_mut::<Map>(a.rcx) else {
            drop(rt);
            cancel_notification(notification, m)?;
            return Ok(ret(E_INVALIDARG));
        };
        let old = map.values.remove(&key);
        let owned = map.values.values().copied().collect();
        rt.own(a.rcx, owned);
        old
    };
    let Some(p) = old else {
        cancel_notification(notification, m)?;
        return Ok(ret(E_BOUNDS));
    };
    if let Err(e) = release(s, m, p) {
        cancel_notification(notification, m)?;
        return Err(e);
    }
    start_notification(notification, m)
}
fn clear(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let notification = match reserve_notification(s, m, a.rcx, String::new(), 0)? {
        Ok(task) => task,
        Err(e) => return Ok(ret(e)),
    };
    let old = {
        let mut rt = lock(s);
        let Some(map) = rt.get_mut::<Map>(a.rcx) else {
            drop(rt);
            cancel_notification(notification, m)?;
            return Ok(ret(E_INVALIDARG));
        };
        let old = std::mem::take(&mut map.values);
        rt.own(a.rcx, vec![]);
        old
    };
    for p in old.into_values() {
        if let Err(e) = release(s, m, p) {
            cancel_notification(notification, m)?;
            return Err(e);
        }
    }
    start_notification(notification, m)
}
pub(super) fn destroy_handlers(o: &mut Object) -> Vec<u64> {
    if let Some(map) = o.payload.downcast_mut::<Map>() {
        return std::mem::take(&mut map.handlers).into_values().collect();
    }
    if let Some(v) = o
        .payload
        .downcast_ref::<ExternalValue>()
        .filter(|v| v.retained)
    {
        return vec![v.pointer];
    }
    vec![]
}
pub(super) fn register(r: &mut ImportRegistry, s: &Arc<ServicesState>) {
    for (name, f) in [
        (
            "CollectionAddChanged",
            add_changed
                as fn(&Arc<ServicesState>, &Win64Args, &mut GuestMemory) -> Outcome<CallbackStart>,
        ),
        ("CollectionRemoveChanged", remove_changed),
        ("CollectionInsert", insert),
        ("CollectionRemove", remove),
        ("CollectionClear", clear),
    ] {
        register_callback(r, s, name, f);
    }
    register_callback(r, s, "CollectionFirst", |s, a, m| first(s, a, m).map(ret));
    register_callback(r, s, "CollectionMapGetView", |s, a, m| {
        get_view(s, a, m).map(ret)
    });
    register_callback(r, s, "CollectionLookup", lookup);
    register_callback(r, s, "CollectionPairValue", value);
    let interfaces = [
        VIEW_METHODS,
        FIRST_METHODS,
        ITERATOR_METHODS,
        MAP_METHODS,
        MAP_VIEW_METHODS,
        PAIR_METHODS,
        OBS_METHODS,
        CHANGED_METHODS,
    ]
    .map(|methods| Interface {
        iid: [0; 16],
        methods,
    });
    register_methods(r, s, &interfaces);
}
