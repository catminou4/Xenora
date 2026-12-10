// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded process-local RPC binding and interface registry.

// These signatures follow the documented Win64 RPC ABI.
#![allow(clippy::too_many_arguments)]

use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use xenora_rpc::binding::{BindingError, StringBinding, Uuid};

type Outcome<T> = Result<T, ExitReason>;
const OK: u32 = 0;
const INVALID_ARG: u32 = 87;
const OUT_OF_MEMORY: u32 = 14;
const INVALID_STRING_BINDING: u32 = 1700;
const INVALID_BINDING: u32 = 1702;
const PROTSEQ_NOT_SUPPORTED: u32 = 1703;
const INVALID_STRING_UUID: u32 = 1705;
const INVALID_ENDPOINT_FORMAT: u32 = 1706;
const INVALID_NETWORK_OPTIONS: u32 = 1724;
const IF_AUTOLISTEN: u32 = 1;
const IF_ALLOW_LOCAL_ONLY: u32 = 0x20;
const ALREADY_LISTENING: u32 = 1713;
const NOT_LISTENING: u32 = 1715;
const UNKNOWN_IF: u32 = 1717;
const NO_BINDINGS: u32 = 1718;
const NO_PROTSEQS_REGISTERED: u32 = 1714;
const MAX_CALLS_TOO_SMALL: u32 = 1742;
const SERVER_UNAVAILABLE: u32 = 1722;
const SERVER_TOO_BUSY: u32 = 1723;
const ALREADY_REGISTERED: u32 = 1711;
const NOT_REGISTERED: u32 = 1753;
const UUID_LOCAL_ONLY: u32 = 1824;
const MAX_ITEMS: usize = 1024;
const MAX_UNITS: usize = 32768;
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
static NEXT_BINDING: AtomicU64 = AtomicU64::new(0x5250_4300_0000);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct InterfaceId(Uuid, u16, u16);
type EndpointRecord = (InterfaceId, Uuid, String);

impl InterfaceId {
    fn compatible(self, requested: Self) -> bool {
        self.0 == requested.0 && self.1 == requested.1 && self.2 >= requested.2
    }
}

struct ServerRegistration {
    generation: u64,
    interface: u64,
    auto_listen: bool,
    max_calls: usize,
}

#[derive(Clone, Copy)]
enum ListenMode {
    Blocking(u64),
    Nonblocking { waiter: Option<u64> },
}

#[derive(Default)]
struct ActiveCalls {
    normal: usize,
    auto: usize,
}

#[derive(Default)]
pub(crate) struct BindingState {
    heap: Option<u64>,
    strings: BTreeMap<u64, bool>,
    vectors: BTreeMap<u64, Vec<u64>>,
    bindings: BTreeMap<u64, StringBinding>,
    endpoints: BTreeSet<EndpointRecord>,
    servers: BTreeMap<InterfaceId, ServerRegistration>,
    protocols: BTreeSet<String>,
    listening: bool,
    listen_mode: Option<ListenMode>,
    max_calls: usize,
    active_normal: usize,
    active_total: usize,
    active: BTreeMap<u64, ActiveCalls>,
    next_generation: u64,
    pending_unregister: BTreeMap<u64, Vec<u64>>,
}

fn fault(e: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(e)
}

fn state(state: &ServicesState) -> std::sync::MutexGuard<'_, BindingState> {
    state.rpc_binding.lock().expect("RPC binding state")
}

fn binding_error(error: BindingError) -> u32 {
    match error {
        BindingError::InvalidUuid => INVALID_STRING_UUID,
        BindingError::InvalidBinding => INVALID_STRING_BINDING,
        BindingError::UnsupportedProtocol => PROTSEQ_NOT_SUPPORTED,
    }
}

fn read_uuid(memory: &GuestMemory, address: u64) -> Outcome<Uuid> {
    let mut bytes = [0; 16];
    if address != 0 {
        memory.read_bytes(address, &mut bytes).map_err(fault)?;
    }
    Ok(Uuid::from_guest_bytes(bytes))
}

fn read_text(memory: &GuestMemory, address: u64, wide: bool) -> Outcome<Option<String>> {
    if address == 0 {
        return Ok(Some(String::new()));
    }
    let mut units = Vec::new();
    for i in 0..MAX_UNITS {
        let offset = i as u64 * if wide { 2 } else { 1 };
        let ptr = address
            .checked_add(offset)
            .ok_or(fault(MemoryError::Overflow))?;
        let value = if wide {
            memory.read_u16(ptr).map_err(fault)?
        } else {
            u16::from(memory.read_u8(ptr).map_err(fault)?)
        };
        if value == 0 {
            return Ok(if wide {
                String::from_utf16(&units).ok()
            } else {
                String::from_utf8(units.into_iter().map(|u| u as u8).collect()).ok()
            });
        }
        units.push(value);
    }
    Ok(None)
}

fn heap_alloc(s: &mut BindingState, memory: &mut GuestMemory, size: usize) -> Option<u64> {
    let heap = match s.heap.filter(|heap| memory.has_heap(*heap)) {
        Some(heap) => heap,
        None => {
            let heap = memory.create_private_heap(0)?;
            s.heap = Some(heap);
            heap
        }
    };
    memory.map_heap_allocation(heap, size).ok()
}

fn allocate_text(
    s: &mut BindingState,
    memory: &mut GuestMemory,
    text: &str,
    wide: bool,
) -> Outcome<Option<u64>> {
    if s.strings.len() >= MAX_ITEMS
        || if wide {
            text.encode_utf16().count() >= MAX_UNITS
        } else {
            text.len() >= MAX_UNITS
        }
    {
        return Ok(None);
    }
    let bytes: Vec<u8> = if wide {
        text.encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        text.bytes().chain(Some(0)).collect()
    };
    let Some(base) = heap_alloc(s, memory, bytes.len()) else {
        return Ok(None);
    };
    if let Err(error) = memory.write_bytes(base, &bytes) {
        if let Some(heap) = s.heap {
            memory.release_heap_allocation(heap, base);
        }
        return Err(fault(error));
    }
    s.strings.insert(base, wide);
    Ok(Some(base))
}

fn free_text(s: &mut BindingState, memory: &mut GuestMemory, ptr: u64) {
    if let Some(heap) = s.heap {
        memory.release_heap_allocation(heap, ptr);
    }
    s.strings.remove(&ptr);
}

fn output_text(
    context: &mut ServiceContext<'_>,
    output: u64,
    text: &str,
    wide: bool,
) -> Outcome<u32> {
    if output == 0 {
        return Ok(INVALID_ARG);
    }
    context.memory.check_write(output, 8).map_err(fault)?;
    let mut s = state(context.state);
    let Some(ptr) = allocate_text(&mut s, context.memory, text, wide)? else {
        return Ok(OUT_OF_MEMORY);
    };
    context.memory.write_u64(output, ptr).map_err(fault)?;
    Ok(OK)
}

pub(crate) fn uuid_create(context: &mut ServiceContext<'_>, output: u64) -> Outcome<u32> {
    context
        .memory
        .write_bytes(output, &crate::services::eventing::uuid())
        .map_err(fault)?;
    Ok(OK)
}

pub(crate) fn uuid_create_sequential(
    context: &mut ServiceContext<'_>,
    output: u64,
) -> Outcome<u32> {
    let uuid = Uuid::sequential(SEQUENCE.fetch_add(1, Ordering::Relaxed));
    context
        .memory
        .write_bytes(output, &uuid.guest_bytes())
        .map_err(fault)?;
    Ok(UUID_LOCAL_ONLY)
}

pub(crate) fn uuid_create_nil(context: &mut ServiceContext<'_>, output: u64) -> Outcome<u32> {
    context
        .memory
        .write_bytes(output, &Uuid::NIL.guest_bytes())
        .map_err(fault)?;
    Ok(OK)
}

fn uuid_from_string(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
    wide: bool,
) -> Outcome<u32> {
    let uuid = if input == 0 {
        Uuid::NIL
    } else {
        let Some(text) = read_text(context.memory, input, wide)? else {
            return Ok(INVALID_STRING_UUID);
        };
        let Ok(uuid) = text.parse::<Uuid>() else {
            return Ok(INVALID_STRING_UUID);
        };
        uuid
    };
    context
        .memory
        .write_bytes(output, &uuid.guest_bytes())
        .map_err(fault)?;
    Ok(OK)
}

fn uuid_to_string(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
    wide: bool,
) -> Outcome<u32> {
    let uuid = read_uuid(context.memory, input)?;
    output_text(context, output, &uuid.to_string(), wide)
}

fn success(memory: &mut GuestMemory, status: u64) -> Outcome<()> {
    if status != 0 {
        memory.write_u32(status, OK).map_err(fault)?;
    }
    Ok(())
}

pub(crate) fn uuid_compare(
    context: &mut ServiceContext<'_>,
    left: u64,
    right: u64,
    status: u64,
) -> Outcome<i32> {
    let left = read_uuid(context.memory, left)?;
    let right = read_uuid(context.memory, right)?;
    success(context.memory, status)?;
    Ok(match left.cmp(&right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}
pub(crate) fn uuid_equal(
    context: &mut ServiceContext<'_>,
    left: u64,
    right: u64,
    status: u64,
) -> Outcome<i32> {
    Ok(i32::from(uuid_compare(context, left, right, status)? == 0))
}
pub(crate) fn uuid_hash(context: &mut ServiceContext<'_>, input: u64, status: u64) -> Outcome<u32> {
    let uuid = read_uuid(context.memory, input)?;
    success(context.memory, status)?;
    Ok(u32::from(uuid.dce_hash()))
}
pub(crate) fn uuid_is_nil(
    context: &mut ServiceContext<'_>,
    input: u64,
    status: u64,
) -> Outcome<i32> {
    let uuid = read_uuid(context.memory, input)?;
    success(context.memory, status)?;
    Ok(i32::from(uuid.is_nil()))
}

fn rpc_string_free(context: &mut ServiceContext<'_>, output: u64, wide: bool) -> Outcome<u32> {
    let pointer = context.memory.read_u64(output).map_err(fault)?;
    if pointer == 0 {
        return Ok(OK);
    }
    context.memory.check_write(output, 8).map_err(fault)?;
    let mut s = state(context.state);
    if s.strings.get(&pointer) != Some(&wide) {
        return Ok(INVALID_ARG);
    }
    free_text(&mut s, context.memory, pointer);
    context.memory.write_u64(output, 0).map_err(fault)?;
    Ok(OK)
}

fn rpc_string_binding_compose(
    context: &mut ServiceContext<'_>,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
    output: u64,
    wide: bool,
) -> Outcome<u32> {
    let mut strings = Vec::new();
    for ptr in [object, protocol, address, endpoint, options] {
        let Some(text) = read_text(context.memory, ptr, wide)? else {
            return Ok(INVALID_STRING_BINDING);
        };
        strings.push(text);
    }
    let [object, protocol, address, endpoint, options]: [String; 5] =
        strings.try_into().expect("five strings");
    let object = if object.is_empty() {
        None
    } else {
        match object.parse::<Uuid>() {
            Ok(uuid) => Some(uuid),
            Err(error) => return Ok(binding_error(error)),
        }
    };
    let mut binding = StringBinding {
        object,
        protseq: protocol.to_ascii_lowercase(),
        network_address: address,
        endpoint: if endpoint.is_empty() {
            None
        } else {
            Some(endpoint)
        },
        options: Vec::new(),
    };
    if !options.is_empty() {
        let parsed = format!("{}:[,{options}]", binding.protseq).parse::<StringBinding>();
        match parsed {
            Ok(parsed) => binding.options = parsed.options,
            Err(error) => return Ok(binding_error(error)),
        }
    }
    let text = binding.to_string();
    if let Err(error) = text.parse::<StringBinding>() {
        return Ok(binding_error(error));
    }
    output_text(context, output, &text, wide)
}

fn rpc_string_binding_parse(
    context: &mut ServiceContext<'_>,
    input: u64,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
    wide: bool,
) -> Outcome<u32> {
    let Some(text) = read_text(context.memory, input, wide)? else {
        return Ok(INVALID_STRING_BINDING);
    };
    let binding = match text.parse::<StringBinding>() {
        Ok(binding) => binding,
        Err(error) => return Ok(binding_error(error)),
    };
    let option_text = binding
        .options
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                xenora_rpc::binding::escape(key),
                xenora_rpc::binding::escape(value)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let strings = [
        binding.object.map(|o| o.to_string()).unwrap_or_default(),
        binding.protseq,
        binding.network_address,
        binding.endpoint.unwrap_or_default(),
        option_text,
    ];
    let outputs = [object, protocol, address, endpoint, options];
    let mut spans: Vec<_> = outputs.into_iter().filter(|out| *out != 0).collect();
    spans.sort_unstable();
    if spans.windows(2).any(|pair| pair[1] - pair[0] < 8) {
        return Ok(INVALID_ARG);
    }
    for output in outputs.into_iter().filter(|out| *out != 0) {
        context.memory.check_write(output, 8).map_err(fault)?;
    }
    let mut s = state(context.state);
    let mut allocated = Vec::new();
    for (output, text) in outputs.into_iter().zip(strings) {
        if output == 0 {
            continue;
        }
        let Some(ptr) = allocate_text(&mut s, context.memory, &text, wide)? else {
            for (_, ptr) in allocated {
                free_text(&mut s, context.memory, ptr);
            }
            return Ok(OUT_OF_MEMORY);
        };
        allocated.push((output, ptr));
    }
    for (output, ptr) in allocated {
        context.memory.write_u64(output, ptr).map_err(fault)?;
    }
    Ok(OK)
}

fn insert_binding(s: &mut BindingState, binding: StringBinding) -> Option<u64> {
    if s.bindings.len() >= MAX_ITEMS {
        return None;
    }
    let handle = NEXT_BINDING.fetch_add(1, Ordering::Relaxed);
    s.bindings.insert(handle, binding);
    Some(handle)
}

fn rpc_binding_from_string_binding(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
    wide: bool,
) -> Outcome<u32> {
    let Some(text) = read_text(context.memory, input, wide)? else {
        return Ok(INVALID_STRING_BINDING);
    };
    let binding = match text.parse::<StringBinding>() {
        Ok(binding) => binding,
        Err(error) => return Ok(binding_error(error)),
    };
    context.memory.check_write(output, 8).map_err(fault)?;
    let mut s = state(context.state);
    let Some(handle) = insert_binding(&mut s, binding) else {
        return Ok(OUT_OF_MEMORY);
    };
    context.memory.write_u64(output, handle).map_err(fault)?;
    Ok(OK)
}

fn rpc_binding_to_string_binding(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
    wide: bool,
) -> Outcome<u32> {
    let binding = state(context.state).bindings.get(&handle).cloned();
    match binding {
        Some(binding) => output_text(context, output, &binding.to_string(), wide),
        None => Ok(INVALID_BINDING),
    }
}

pub(crate) fn rpc_binding_copy(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
) -> Outcome<u32> {
    let mut s = state(context.state);
    let Some(binding) = s.bindings.get(&handle).cloned() else {
        return Ok(INVALID_BINDING);
    };
    context.memory.check_write(output, 8).map_err(fault)?;
    let Some(handle) = insert_binding(&mut s, binding) else {
        return Ok(OUT_OF_MEMORY);
    };
    context.memory.write_u64(output, handle).map_err(fault)?;
    Ok(OK)
}
pub(crate) fn rpc_binding_free(context: &mut ServiceContext<'_>, input: u64) -> Outcome<u32> {
    let handle = context.memory.read_u64(input).map_err(fault)?;
    context.memory.check_write(input, 8).map_err(fault)?;
    if state(context.state).bindings.remove(&handle).is_none() {
        return Ok(INVALID_BINDING);
    }
    context.memory.write_u64(input, 0).map_err(fault)?;
    Ok(OK)
}

pub(crate) fn rpc_binding_set_object(
    context: &mut ServiceContext<'_>,
    handle: u64,
    object: u64,
) -> Outcome<u32> {
    let uuid = read_uuid(context.memory, object)?;
    let mut s = state(context.state);
    let Some(binding) = s.bindings.get_mut(&handle) else {
        return Ok(INVALID_BINDING);
    };
    binding.object = if uuid.is_nil() { None } else { Some(uuid) };
    Ok(OK)
}
pub(crate) fn rpc_binding_inq_object(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
) -> Outcome<u32> {
    let s = state(context.state);
    let Some(binding) = s.bindings.get(&handle) else {
        return Ok(INVALID_BINDING);
    };
    context
        .memory
        .write_bytes(output, &binding.object.unwrap_or_default().guest_bytes())
        .map_err(fault)?;
    Ok(OK)
}
pub(crate) fn rpc_binding_reset(context: &mut ServiceContext<'_>, handle: u64) -> Outcome<u32> {
    let mut s = state(context.state);
    let Some(binding) = s.bindings.get_mut(&handle) else {
        return Ok(INVALID_BINDING);
    };
    binding.endpoint = None;
    Ok(OK)
}

fn interface_id(memory: &GuestMemory, address: u64) -> Outcome<Option<InterfaceId>> {
    if address == 0 {
        return Ok(None);
    }
    let mut record = [0; 24];
    memory.read_bytes(address, &mut record).map_err(fault)?;
    if u32::from_le_bytes(record[..4].try_into().expect("four bytes")) < 24 {
        return Ok(None);
    }
    Ok(Some(InterfaceId(
        Uuid::from_guest_bytes(record[4..20].try_into().expect("sixteen bytes")),
        u16::from_le_bytes([record[20], record[21]]),
        u16::from_le_bytes([record[22], record[23]]),
    )))
}

fn read_vector(memory: &GuestMemory, address: u64) -> Outcome<Option<Vec<u64>>> {
    if address == 0 {
        return Ok(None);
    }
    let count = memory.read_u32(address).map_err(fault)? as usize;
    if count == 0 || count > MAX_ITEMS {
        return Ok(None);
    }
    let mut bytes = vec![0; 8 + count * 8];
    memory.read_bytes(address, &mut bytes).map_err(fault)?;
    Ok(Some(
        bytes[8..]
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes)
            .collect(),
    ))
}

fn endpoint_records(
    context: &mut ServiceContext<'_>,
    interface: u64,
    bindings: u64,
    objects: u64,
) -> Outcome<Result<Vec<EndpointRecord>, u32>> {
    let Some(id) = interface_id(context.memory, interface)? else {
        return Ok(Err(UNKNOWN_IF));
    };
    let Some(handles) = read_vector(context.memory, bindings)? else {
        return Ok(Err(INVALID_ARG));
    };
    let uuids = if objects == 0 {
        vec![Uuid::NIL]
    } else {
        let Some(vector) = read_vector(context.memory, objects)? else {
            return Ok(Err(INVALID_ARG));
        };
        let mut uuids = Vec::new();
        for ptr in vector {
            uuids.push(read_uuid(context.memory, ptr)?);
        }
        uuids
    };
    if handles.len() * uuids.len() > MAX_ITEMS {
        return Ok(Err(OUT_OF_MEMORY));
    }
    let s = state(context.state);
    let mut records = Vec::new();
    for handle in handles {
        let Some(binding) = s.bindings.get(&handle) else {
            return Ok(Err(INVALID_BINDING));
        };
        if binding.protseq != "ncalrpc" || !binding.network_address.is_empty() {
            return Ok(Err(PROTSEQ_NOT_SUPPORTED));
        }
        if !binding.options.is_empty() {
            return Ok(Err(INVALID_NETWORK_OPTIONS));
        }
        let Some(endpoint) = &binding.endpoint else {
            return Ok(Err(INVALID_ENDPOINT_FORMAT));
        };
        for uuid in &uuids {
            records.push((id, *uuid, endpoint.clone()));
        }
    }
    Ok(Ok(records))
}

fn rpc_ep_register(
    context: &mut ServiceContext<'_>,
    interface: u64,
    bindings: u64,
    objects: u64,
    annotation: u64,
    wide: bool,
) -> Outcome<u32> {
    if read_text(context.memory, annotation, wide)?.is_none() {
        return Ok(INVALID_ARG);
    }
    let records = match endpoint_records(context, interface, bindings, objects)? {
        Ok(records) => records,
        Err(status) => return Ok(status),
    };
    let mut s = state(context.state);
    if s.endpoints.len() + records.len() > MAX_ITEMS {
        return Ok(OUT_OF_MEMORY);
    }
    s.endpoints.extend(records);
    Ok(OK)
}
pub(crate) fn rpc_ep_unregister(
    context: &mut ServiceContext<'_>,
    interface: u64,
    bindings: u64,
    objects: u64,
) -> Outcome<u32> {
    let records = match endpoint_records(context, interface, bindings, objects)? {
        Ok(records) => records,
        Err(status) => return Ok(status),
    };
    let mut s = state(context.state);
    if records.iter().any(|record| !s.endpoints.contains(record)) {
        return Ok(NOT_REGISTERED);
    }
    for record in records {
        s.endpoints.remove(&record);
    }
    Ok(OK)
}
pub(crate) fn rpc_ep_resolve_binding(
    context: &mut ServiceContext<'_>,
    handle: u64,
    interface: u64,
) -> Outcome<u32> {
    let Some(id) = interface_id(context.memory, interface)? else {
        return Ok(UNKNOWN_IF);
    };
    let mut s = state(context.state);
    let Some(binding) = s.bindings.get(&handle) else {
        return Ok(INVALID_BINDING);
    };
    if !binding.options.is_empty() {
        return Ok(INVALID_NETWORK_OPTIONS);
    }
    let object = binding.object.unwrap_or_default();
    if binding.endpoint.is_some() {
        return Ok(OK);
    }
    if binding.protseq != "ncalrpc" || !binding.network_address.is_empty() {
        return Ok(PROTSEQ_NOT_SUPPORTED);
    }
    let endpoint = s
        .endpoints
        .iter()
        .find(|(key, uuid, ep)| {
            key.compatible(id)
                && *uuid == object
                && binding.endpoint.as_ref().is_none_or(|value| value == ep)
        })
        .map(|(_, _, ep)| ep.clone());
    let Some(endpoint) = endpoint else {
        return Ok(NOT_REGISTERED);
    };
    if let Some(binding) = s.bindings.get_mut(&handle) {
        binding.endpoint = Some(endpoint);
    }
    Ok(OK)
}

pub(crate) fn rpc_server_register_if(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    manager_epv: u64,
) -> Outcome<u32> {
    register_interface(context, interface, manager_type, manager_epv, 0, 0)
}

fn register_interface(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    manager_epv: u64,
    flags: u32,
    max_calls: u32,
) -> Outcome<u32> {
    if !read_uuid(context.memory, manager_type)?.is_nil() || manager_epv != 0 {
        return Ok(INVALID_ARG);
    }
    let Some(id) = interface_id(context.memory, interface)? else {
        return Ok(UNKNOWN_IF);
    };
    let mut s = state(context.state);
    if s.servers.contains_key(&id) {
        return Ok(ALREADY_REGISTERED);
    }
    if s.servers.len() >= MAX_ITEMS {
        return Ok(OUT_OF_MEMORY);
    }
    let Some(generation) = s.next_generation.checked_add(1) else {
        return Ok(OUT_OF_MEMORY);
    };
    s.next_generation = generation;
    s.servers.insert(
        id,
        ServerRegistration {
            generation,
            interface,
            auto_listen: flags & IF_AUTOLISTEN != 0,
            max_calls: bounded_call_hint(max_calls),
        },
    );
    Ok(OK)
}
pub(crate) fn rpc_server_register_if_ex(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    manager_epv: u64,
    flags: u32,
    max_calls: u32,
    callback: u64,
) -> Outcome<u32> {
    if flags & !(IF_AUTOLISTEN | IF_ALLOW_LOCAL_ONLY) != 0 || callback != 0 {
        return Ok(INVALID_ARG);
    }
    register_interface(
        context,
        interface,
        manager_type,
        manager_epv,
        flags,
        max_calls,
    )
}
pub(crate) fn rpc_server_register_if2(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    manager_epv: u64,
    flags: u32,
    max_calls: u32,
    // Microsoft documents that MaxRpcSize has no effect for ncalrpc.
    _max_rpc_size: u32,
    callback: u64,
) -> Outcome<u32> {
    rpc_server_register_if_ex(
        context,
        interface,
        manager_type,
        manager_epv,
        flags,
        max_calls,
        callback,
    )
}
pub(crate) fn rpc_server_register_if3(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    manager_epv: u64,
    flags: u32,
    max_calls: u32,
    max_rpc_size: u32,
    callback: u64,
    security_descriptor: u64,
) -> Outcome<u32> {
    if security_descriptor != 0 {
        return Ok(INVALID_ARG);
    }
    rpc_server_register_if2(
        context,
        interface,
        manager_type,
        manager_epv,
        flags,
        max_calls,
        max_rpc_size,
        callback,
    )
}
pub(crate) fn rpc_server_unregister_if(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    wait: u32,
) -> Outcome<u32> {
    let mut s = state(context.state);
    if let Some(pending) = s.pending_unregister.get(&context.teb) {
        if pending
            .iter()
            .any(|generation| s.active.contains_key(generation))
        {
            return Err(ExitReason::GuestBlocked);
        }
        s.pending_unregister.remove(&context.teb);
        return Ok(OK);
    }
    if !read_uuid(context.memory, manager_type)?.is_nil() {
        return Ok(INVALID_ARG);
    }
    let id = if interface == 0 {
        None
    } else {
        let Some(id) = interface_id(context.memory, interface)? else {
            return Ok(UNKNOWN_IF);
        };
        if !s.servers.contains_key(&id) {
            return Ok(UNKNOWN_IF);
        }
        Some(id)
    };
    let affected = |key: &InterfaceId, record: &ServerRegistration| {
        id.map_or(!record.auto_listen, |id| id == *key)
    };
    let pending: Vec<_> = s
        .servers
        .iter()
        .filter(|(key, record)| affected(key, record) && wait != 0)
        .map(|(_, record)| record.generation)
        .filter(|generation| s.active.contains_key(generation))
        .collect();
    if !pending.is_empty() {
        if !context.state.hooks.is_attached() {
            return Ok(INVALID_ARG);
        }
        if s.pending_unregister.len() >= MAX_ITEMS {
            return Ok(OUT_OF_MEMORY);
        }
    }
    s.servers.retain(|key, record| !affected(key, record));
    if pending.is_empty() {
        return Ok(OK);
    }
    s.pending_unregister.insert(context.teb, pending);
    Err(ExitReason::GuestBlocked)
}
pub(crate) fn rpc_server_unregister_if_ex(
    context: &mut ServiceContext<'_>,
    interface: u64,
    manager_type: u64,
    rundown: i32,
) -> Outcome<u32> {
    if rundown != 0 {
        return Ok(INVALID_ARG);
    }
    rpc_server_unregister_if(context, interface, manager_type, 1)
}
fn rpc_server_use_protseq_ep(
    context: &mut ServiceContext<'_>,
    protocol: u64,
    _max_calls: u32,
    endpoint: u64,
    security_descriptor: u64,
    wide: bool,
) -> Outcome<u32> {
    if security_descriptor != 0 {
        return Ok(INVALID_ARG);
    }
    if read_text(context.memory, protocol, wide)?.as_deref() != Some("ncalrpc") {
        return Ok(PROTSEQ_NOT_SUPPORTED);
    }
    let Some(endpoint) = read_text(context.memory, endpoint, wide)?.filter(|text| !text.is_empty())
    else {
        return Ok(INVALID_ENDPOINT_FORMAT);
    };
    let mut s = state(context.state);
    if s.protocols.len() >= MAX_ITEMS {
        return Ok(OUT_OF_MEMORY);
    }
    s.protocols.insert(endpoint);
    Ok(OK)
}
fn bounded_call_hint(max_calls: u32) -> usize {
    // Windows treats the limit as a hint. The documented default (1234)
    // and zero for auto-listen registrations use our process resource cap.
    if max_calls == 0 || max_calls == 1234 {
        MAX_ITEMS
    } else {
        (max_calls as usize).min(MAX_ITEMS)
    }
}

pub(crate) fn rpc_server_listen(
    context: &mut ServiceContext<'_>,
    minimum: u32,
    maximum: u32,
    dont_wait: u32,
) -> Outcome<u32> {
    let mut s = state(context.state);
    if let Some(ListenMode::Blocking(teb)) = s.listen_mode {
        if teb == context.teb {
            if !s.listening && s.active_normal == 0 {
                s.listen_mode = None;
                return Ok(OK);
            }
            return Err(ExitReason::GuestBlocked);
        }
        return Ok(ALREADY_LISTENING);
    }
    if s.listening
        || s.active_normal != 0
        || matches!(
            s.listen_mode,
            Some(ListenMode::Nonblocking { waiter: Some(_) })
        )
    {
        return Ok(ALREADY_LISTENING);
    }
    if maximum == 0 || maximum.min(0x7fff_ffff) < minimum {
        return Ok(MAX_CALLS_TOO_SMALL);
    }
    if s.protocols.is_empty() {
        return Ok(NO_PROTSEQS_REGISTERED);
    }
    if dont_wait == 0 && !context.state.hooks.is_attached() {
        return Ok(INVALID_ARG);
    }
    s.listening = true;
    s.max_calls = bounded_call_hint(maximum);
    if dont_wait != 0 {
        s.listen_mode = Some(ListenMode::Nonblocking { waiter: None });
        Ok(OK)
    } else {
        s.listen_mode = Some(ListenMode::Blocking(context.teb));
        Err(ExitReason::GuestBlocked)
    }
}

pub(crate) fn rpc_mgmt_stop_server_listening(
    context: &mut ServiceContext<'_>,
    handle: u64,
) -> Outcome<u32> {
    let mut s = state(context.state);
    if handle != 0 {
        let Some(binding) = s.bindings.get(&handle) else {
            return Ok(INVALID_BINDING);
        };
        if binding.protseq != "ncalrpc"
            || !binding.network_address.is_empty()
            || !binding.options.is_empty()
            || binding
                .endpoint
                .as_ref()
                .is_none_or(|ep| !s.protocols.contains(ep))
        {
            return Ok(INVALID_BINDING);
        }
    }
    if !s.listening {
        return Ok(NOT_LISTENING);
    }
    s.listening = false;
    drop(s);
    context.state.hooks.signal();
    Ok(OK)
}

pub(crate) fn rpc_mgmt_wait_server_listen(context: &mut ServiceContext<'_>) -> Outcome<u32> {
    let mut s = state(context.state);
    let Some(ListenMode::Nonblocking { waiter }) = s.listen_mode else {
        return Ok(if s.listening {
            ALREADY_LISTENING
        } else {
            NOT_LISTENING
        });
    };
    if waiter.is_some_and(|teb| teb != context.teb) {
        return Ok(ALREADY_LISTENING);
    }
    if !s.listening && s.active_normal == 0 {
        s.listen_mode = None;
        return Ok(OK);
    }
    if !context.state.hooks.is_attached() {
        return Ok(INVALID_ARG);
    }
    s.listen_mode = Some(ListenMode::Nonblocking {
        waiter: Some(context.teb),
    });
    Err(ExitReason::GuestBlocked)
}

pub(crate) fn rpc_server_inq_bindings(
    context: &mut ServiceContext<'_>,
    output: u64,
) -> Outcome<u32> {
    let mut s = state(context.state);
    if s.protocols.is_empty() {
        return Ok(NO_BINDINGS);
    }
    let endpoints: Vec<_> = s.protocols.iter().cloned().collect();
    if s.vectors.len() >= MAX_ITEMS || s.bindings.len() + endpoints.len() > MAX_ITEMS {
        return Ok(OUT_OF_MEMORY);
    }
    context.memory.check_write(output, 8).map_err(fault)?;
    let Some(base) = heap_alloc(&mut s, context.memory, 8 + endpoints.len() * 8) else {
        return Ok(OUT_OF_MEMORY);
    };
    let mut handles = Vec::new();
    for endpoint in endpoints {
        let binding = StringBinding {
            object: None,
            protseq: "ncalrpc".into(),
            network_address: String::new(),
            endpoint: Some(endpoint),
            options: Vec::new(),
        };
        handles.push(insert_binding(&mut s, binding).expect("capacity checked"));
    }
    let count = handles.len() as u32;
    let mut bytes = Vec::with_capacity(8 + handles.len() * 8);
    bytes.extend_from_slice(&count.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    for handle in &handles {
        bytes.extend_from_slice(&handle.to_le_bytes());
    }
    context.memory.write_bytes(base, &bytes).map_err(fault)?;
    s.vectors.insert(base, handles);
    context.memory.write_u64(output, base).map_err(fault)?;
    Ok(OK)
}
pub(crate) fn rpc_binding_vector_free(
    context: &mut ServiceContext<'_>,
    input: u64,
) -> Outcome<u32> {
    let base = context.memory.read_u64(input).map_err(fault)?;
    context.memory.check_write(input, 8).map_err(fault)?;
    let mut s = state(context.state);
    let Some(handles) = s.vectors.remove(&base) else {
        return Ok(INVALID_ARG);
    };
    for handle in handles {
        s.bindings.remove(&handle);
    }
    if let Some(heap) = s.heap {
        context.memory.release_heap_allocation(heap, base);
    }
    context.memory.write_u64(input, 0).map_err(fault)?;
    Ok(OK)
}
/// Holds one accepted server call until its guest execution and cleanup finish.
/// The callback scheduler owns the lease, so completion, error and unwind all
/// release the count without keeping the registry mutex locked.
pub(crate) struct CallLease {
    services: Arc<ServicesState>,
    generation: u64,
    auto: bool,
}

impl Drop for CallLease {
    fn drop(&mut self) {
        let mut s = state(&self.services);
        if let Some(calls) = s.active.get_mut(&self.generation) {
            if self.auto {
                calls.auto -= 1;
            } else {
                calls.normal -= 1;
            }
            if calls.normal == 0 && calls.auto == 0 {
                s.active.remove(&self.generation);
            }
        }
        if !self.auto {
            s.active_normal -= 1;
        }
        s.active_total -= 1;
        drop(s);
        self.services.hooks.signal();
    }
}

pub(crate) fn begin_server_call(
    services: &Arc<ServicesState>,
    interface: u64,
) -> Result<CallLease, u32> {
    let mut s = state(services);
    let Some(server) = s
        .servers
        .values()
        .find(|server| server.interface == interface)
    else {
        return Err(SERVER_UNAVAILABLE);
    };
    let auto = server.auto_listen;
    let generation = server.generation;
    if !auto && !s.listening {
        return Err(SERVER_UNAVAILABLE);
    }
    if s.active_total >= MAX_ITEMS
        || (!auto && s.active_normal >= s.max_calls)
        || (auto
            && s.active
                .get(&generation)
                .is_some_and(|calls| calls.auto >= server.max_calls))
    {
        return Err(SERVER_TOO_BUSY);
    }
    let calls = s.active.entry(generation).or_default();
    if auto {
        calls.auto += 1;
    } else {
        calls.normal += 1;
        s.active_normal += 1;
    }
    s.active_total += 1;
    Ok(CallLease {
        services: Arc::clone(services),
        generation,
        auto,
    })
}

pub(crate) fn resolve_server(
    services: &ServicesState,
    binding: u64,
    interface: u64,
    memory: &GuestMemory,
) -> Outcome<Option<u64>> {
    let Some(id) = interface_id(memory, interface)? else {
        return Ok(None);
    };
    let mut s = state(services);
    let Some(record) = s.bindings.get(&binding) else {
        return Ok(None);
    };
    if record.protseq != "ncalrpc"
        || !record.network_address.is_empty()
        || !record.options.is_empty()
    {
        return Ok(None);
    }
    let endpoint = record.endpoint.clone().or_else(|| {
        let object = record.object.unwrap_or_default();
        s.endpoints
            .iter()
            .find(|(key, uuid, ep)| {
                key.compatible(id) && *uuid == object && s.protocols.contains(ep)
            })
            .map(|(_, _, ep)| ep.clone())
    });
    let Some(endpoint) = endpoint else {
        return Ok(None);
    };
    if !s.protocols.contains(&endpoint) {
        return Ok(None);
    }
    let server = s
        .servers
        .iter()
        .find(|(key, server)| key.compatible(id) && (s.listening || server.auto_listen))
        .map(|(_, server)| server.interface);
    if server.is_some()
        && let Some(record) = s.bindings.get_mut(&binding)
    {
        record.endpoint = Some(endpoint);
    }
    Ok(server)
}
pub(crate) fn uuid_from_string_a(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    uuid_from_string(context, input, output, false)
}
pub(crate) fn uuid_from_string_w(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    uuid_from_string(context, input, output, true)
}
pub(crate) fn uuid_to_string_a(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    uuid_to_string(context, input, output, false)
}
pub(crate) fn uuid_to_string_w(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    uuid_to_string(context, input, output, true)
}
pub(crate) fn rpc_string_free_a(context: &mut ServiceContext<'_>, output: u64) -> Outcome<u32> {
    rpc_string_free(context, output, false)
}
pub(crate) fn rpc_string_free_w(context: &mut ServiceContext<'_>, output: u64) -> Outcome<u32> {
    rpc_string_free(context, output, true)
}
pub(crate) fn rpc_string_binding_compose_a(
    context: &mut ServiceContext<'_>,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_string_binding_compose(
        context, object, protocol, address, endpoint, options, output, false,
    )
}
pub(crate) fn rpc_string_binding_compose_w(
    context: &mut ServiceContext<'_>,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_string_binding_compose(
        context, object, protocol, address, endpoint, options, output, true,
    )
}
pub(crate) fn rpc_string_binding_parse_a(
    context: &mut ServiceContext<'_>,
    input: u64,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
) -> Outcome<u32> {
    rpc_string_binding_parse(
        context, input, object, protocol, address, endpoint, options, false,
    )
}
pub(crate) fn rpc_string_binding_parse_w(
    context: &mut ServiceContext<'_>,
    input: u64,
    object: u64,
    protocol: u64,
    address: u64,
    endpoint: u64,
    options: u64,
) -> Outcome<u32> {
    rpc_string_binding_parse(
        context, input, object, protocol, address, endpoint, options, true,
    )
}
pub(crate) fn rpc_binding_from_string_binding_a(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_binding_from_string_binding(context, input, output, false)
}
pub(crate) fn rpc_binding_from_string_binding_w(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_binding_from_string_binding(context, input, output, true)
}
pub(crate) fn rpc_binding_to_string_binding_a(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_binding_to_string_binding(context, handle, output, false)
}
pub(crate) fn rpc_binding_to_string_binding_w(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
) -> Outcome<u32> {
    rpc_binding_to_string_binding(context, handle, output, true)
}
pub(crate) fn rpc_ep_register_a(
    context: &mut ServiceContext<'_>,
    interface: u64,
    bindings: u64,
    objects: u64,
    annotation: u64,
) -> Outcome<u32> {
    rpc_ep_register(context, interface, bindings, objects, annotation, false)
}
pub(crate) fn rpc_ep_register_w(
    context: &mut ServiceContext<'_>,
    interface: u64,
    bindings: u64,
    objects: u64,
    annotation: u64,
) -> Outcome<u32> {
    rpc_ep_register(context, interface, bindings, objects, annotation, true)
}
pub(crate) fn rpc_server_use_protseq_ep_a(
    context: &mut ServiceContext<'_>,
    protocol: u64,
    max_calls: u32,
    endpoint: u64,
    security_descriptor: u64,
) -> Outcome<u32> {
    rpc_server_use_protseq_ep(
        context,
        protocol,
        max_calls,
        endpoint,
        security_descriptor,
        false,
    )
}
pub(crate) fn rpc_server_use_protseq_ep_w(
    context: &mut ServiceContext<'_>,
    protocol: u64,
    max_calls: u32,
    endpoint: u64,
    security_descriptor: u64,
) -> Outcome<u32> {
    rpc_server_use_protseq_ep(
        context,
        protocol,
        max_calls,
        endpoint,
        security_descriptor,
        true,
    )
}

pub(crate) fn binding_is_live(services: &ServicesState, handle: u64) -> bool {
    state(services).bindings.contains_key(&handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::MockClock;

    #[test]
    fn unregister_wait_drains_only_removed_registration_generations() {
        use crate::cpu::CpuState;
        use crate::memory::MemoryPermissions;

        const NORMAL: u64 = 0x10000;
        const AUTO: u64 = NORMAL + 0x100;
        let services = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut memory = GuestMemory::new();
        memory
            .map_region(NORMAL, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        for (address, uuid) in [(NORMAL, 1), (AUTO, 2)] {
            memory.write_u32(address, 24).unwrap();
            memory
                .write_bytes(address + 4, &Uuid::sequential(uuid).guest_bytes())
                .unwrap();
            memory.write_u16(address + 20, 1).unwrap();
        }
        let mut cpu = CpuState::new(0, 0);
        cpu.gs_base = 0x70000;
        let mut context = ServiceContext {
            state: &services,
            teb: cpu.gs_base,
            memory: &mut memory,
        };
        state(&services).protocols.insert("lease-test".into());
        assert_eq!(rpc_server_register_if(&mut context, NORMAL, 0, 0), Ok(OK));
        assert_eq!(
            rpc_server_register_if_ex(&mut context, AUTO, 0, 0, IF_AUTOLISTEN, 0, 0),
            Ok(OK)
        );
        assert_eq!(rpc_server_listen(&mut context, 1, 4, 1), Ok(OK));
        let old = begin_server_call(&services, NORMAL).unwrap();
        let auto = begin_server_call(&services, AUTO).unwrap();
        // A direct adapter cannot suspend and must leave the registration in place.
        assert_eq!(
            rpc_server_unregister_if(&mut context, 0, 0, 1),
            Ok(INVALID_ARG)
        );
        assert!(begin_server_call(&services, NORMAL).is_ok());
        services.attach_scheduler(&cpu, context.memory).unwrap();
        assert_eq!(
            rpc_server_unregister_if(&mut context, 0, 0, 1),
            Err(ExitReason::GuestBlocked)
        );
        assert!(matches!(
            begin_server_call(&services, NORMAL),
            Err(SERVER_UNAVAILABLE)
        ));
        assert!(begin_server_call(&services, AUTO).is_ok());
        // A second guest thread can register the same interface while the first waits.
        context.teb += 0x1000;
        assert_eq!(rpc_server_register_if(&mut context, NORMAL, 0, 0), Ok(OK));
        let new = begin_server_call(&services, NORMAL).unwrap();
        assert_eq!(
            rpc_server_unregister_if_ex(&mut context, NORMAL, 0, 1),
            Ok(INVALID_ARG)
        );
        assert_eq!(
            rpc_server_unregister_if_ex(&mut context, NORMAL, 0, 0),
            Err(ExitReason::GuestBlocked)
        );
        context.teb = cpu.gs_base;
        assert_eq!(
            rpc_server_unregister_if(&mut context, 0, 0, 1),
            Err(ExitReason::GuestBlocked)
        );
        drop(old);
        assert_eq!(rpc_server_unregister_if(&mut context, 0, 0, 1), Ok(OK));
        context.teb += 0x1000;
        assert_eq!(
            rpc_server_unregister_if_ex(&mut context, NORMAL, 0, 0),
            Err(ExitReason::GuestBlocked)
        );
        drop(new);
        assert_eq!(
            rpc_server_unregister_if_ex(&mut context, NORMAL, 0, 0),
            Ok(OK)
        );
        assert_eq!(rpc_server_unregister_if(&mut context, AUTO, 0, 0), Ok(OK));
        assert!(matches!(
            begin_server_call(&services, AUTO),
            Err(SERVER_UNAVAILABLE)
        ));
        drop(auto);
        assert!(state(&services).pending_unregister.is_empty());
        assert_eq!(state(&services).active_total, 0);
    }

    #[test]
    fn normal_listener_wait_drains_only_normal_call_leases() {
        let services = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut memory = GuestMemory::new();
        let mut context = ServiceContext {
            state: &services,
            teb: 0x70000,
            memory: &mut memory,
        };
        {
            let mut s = state(&services);
            s.protocols.insert("lease-test".into());
            s.servers.insert(
                InterfaceId(Uuid::sequential(1), 1, 0),
                ServerRegistration {
                    generation: 1,
                    interface: 1,
                    auto_listen: false,
                    max_calls: MAX_ITEMS,
                },
            );
            s.servers.insert(
                InterfaceId(Uuid::sequential(2), 1, 0),
                ServerRegistration {
                    generation: 2,
                    interface: 2,
                    auto_listen: true,
                    max_calls: 1,
                },
            );
        }
        assert_eq!(rpc_server_listen(&mut context, 1, 1, 1), Ok(OK));
        let normal = begin_server_call(&services, 1).unwrap();
        let auto = begin_server_call(&services, 2).unwrap();
        assert!(matches!(
            begin_server_call(&services, 1),
            Err(SERVER_TOO_BUSY)
        ));
        assert!(matches!(
            begin_server_call(&services, 2),
            Err(SERVER_TOO_BUSY)
        ));
        assert_eq!(rpc_mgmt_stop_server_listening(&mut context, 0), Ok(OK));
        assert!(matches!(
            begin_server_call(&services, 1),
            Err(SERVER_UNAVAILABLE)
        ));
        // The direct, unscheduled adapter cannot wait on a live call.
        assert_eq!(rpc_mgmt_wait_server_listen(&mut context), Ok(INVALID_ARG));
        drop(normal);
        assert_eq!(rpc_mgmt_wait_server_listen(&mut context), Ok(OK));
        assert_eq!(state(&services).active_total, 1);
        drop(auto);
        let another_auto = begin_server_call(&services, 2).unwrap();
        drop(another_auto);
        let s = state(&services);
        assert_eq!(s.active_total, 0);
        assert_eq!(s.active_normal, 0);
        assert!(s.active.is_empty());
    }
}
