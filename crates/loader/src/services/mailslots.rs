// SPDX-License-Identifier: GPL-3.0-or-later

//! Local mailslots. Names live in the session, server handles own a bounded
//! datagram queue, and clients open the same local `\\.\mailslot\...` name
//! through CreateFile. See Microsoft Learn: CreateMailslotW, GetMailslotInfo
//! and SetMailslotInfo.

use super::{GuestObject, ServicesState, threads::Pending};
use crate::{cpu::ExitReason, memory::GuestMemory, runtime::ServiceContext};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const INVALID_HANDLE: u64 = u64::MAX;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_SEM_TIMEOUT: u32 = 121;
const ERROR_NOACCESS: u32 = 998;
const MAILSLOT_NO_MESSAGE: u32 = u32::MAX;
const MAILSLOT_WAIT_FOREVER: u32 = u32::MAX;
const MAX_SLOTS: usize = 128;
const MAX_MESSAGES: usize = 1024;
const MAX_MESSAGE: usize = 1024 * 1024;
const MAX_QUEUE_BYTES: usize = 1024 * 1024;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);

type Outcome<T> = Result<T, ExitReason>;

#[derive(Default)]
pub(super) struct MailslotNamespace {
    servers: BTreeMap<String, Weak<Slot>>,
}

impl MailslotNamespace {
    fn live(&mut self, key: &str) -> Option<Arc<Slot>> {
        let live = self.servers.get(key).and_then(Weak::upgrade);
        if live.is_none() {
            self.servers.remove(key);
        }
        live
    }

    fn prune(&mut self) {
        self.servers.retain(|_, slot| slot.strong_count() != 0);
    }
}

struct Slot {
    id: u64,
    max_message: u32,
    timeout: Mutex<u32>,
    queue: Mutex<VecDeque<Vec<u8>>>,
    queued_bytes: Mutex<usize>,
}

enum EndpointKind {
    Server(Arc<Slot>),
    Client(Weak<Slot>),
}

pub(super) struct Endpoint {
    kind: EndpointKind,
}

impl Endpoint {
    fn server_slot(&self) -> Option<&Arc<Slot>> {
        match &self.kind {
            EndpointKind::Server(slot) => Some(slot),
            EndpointKind::Client(_) => None,
        }
    }
}

fn key(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    let suffix = lower.strip_prefix("\\\\.\\mailslot\\")?;
    if suffix.is_empty()
        || name.encode_utf16().count() > 256
        || suffix.split('\\').any(|part| {
            part.is_empty() || part == "." || part == ".." || part.chars().any(char::is_control)
        })
    {
        return None;
    }
    Some(lower)
}

fn read_path(memory: &GuestMemory, address: u64, wide: bool) -> Result<Option<String>, ExitReason> {
    let result = if wide {
        super::files::read_guest_path(memory, address)
    } else {
        super::files::read_guest_path_a(memory, address)
    };
    result.map_err(ExitReason::MemoryFault)
}

/// CreateMailslotA/W: create the one local server queue for a session name.
/// Microsoft requires the local name to be unique; duplicated or inherited
/// handles may share that queue, but a second independent server of the same
/// local name is refused rather than silently becoming a broadcast peer.
fn create(
    ctx: &mut ServiceContext<'_>,
    address: u64,
    max_message: u32,
    timeout: u32,
    security: u64,
    wide: bool,
) -> Outcome<u64> {
    let state = ctx.state;
    let teb = ctx.teb;
    if security != 0 {
        return state.fail(teb, ERROR_NOT_SUPPORTED, INVALID_HANDLE);
    }
    if max_message as usize > MAX_MESSAGE {
        return state.fail(teb, ERROR_INVALID_PARAMETER, INVALID_HANDLE);
    }
    let Some(path) = read_path(ctx.memory, address, wide)? else {
        return state.fail(teb, ERROR_INVALID_NAME, INVALID_HANDLE);
    };
    let Some(key) = key(&path) else {
        return state.fail(teb, ERROR_INVALID_NAME, INVALID_HANDLE);
    };
    let mut namespace = state.session.mailslots.lock().expect("mailslot namespace");
    namespace.prune();
    if namespace.live(&key).is_some() {
        return state.fail(teb, ERROR_ALREADY_EXISTS, INVALID_HANDLE);
    }
    if namespace.servers.len() >= MAX_SLOTS {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, INVALID_HANDLE);
    }
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, INVALID_HANDLE);
    };
    let slot = Arc::new(Slot {
        id: NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed),
        max_message,
        timeout: Mutex::new(timeout),
        queue: Mutex::new(VecDeque::new()),
        queued_bytes: Mutex::new(0),
    });
    namespace.servers.insert(key, Arc::downgrade(&slot));
    objects.insert_handle(
        handle,
        GuestObject::Mailslot(Arc::new(Endpoint {
            kind: EndpointKind::Server(slot),
        })),
    );
    Ok(handle)
}

pub fn create_mailslot_a(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    max_message: u32,
    timeout: u32,
    security: u64,
) -> Outcome<u64> {
    create(ctx, name, max_message, timeout, security, false)
}

pub fn create_mailslot_w(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    max_message: u32,
    timeout: u32,
    security: u64,
) -> Outcome<u64> {
    create(ctx, name, max_message, timeout, security, true)
}

/// Open a client through CreateFile's `\\.\mailslot\...` path. The client is
/// a write-only endpoint bound to that server instance. The weak reference
/// does not keep the server alive and cannot accidentally attach an old client
/// to a different server that later reuses the same local name.
pub(super) fn open(
    state: &ServicesState,
    teb: u64,
    name: &str,
    access: u32,
    share: u32,
    disposition: u32,
    flags: u32,
) -> Outcome<u64> {
    let fail = |error| state.fail(teb, error, INVALID_HANDLE);
    if access != 0x4000_0000
        || share & 1 == 0
        || share & !3 != 0
        || disposition != 3
        || flags & !(0x80 | FILE_FLAG_OVERLAPPED) != 0
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if flags & FILE_FLAG_OVERLAPPED != 0 {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let Some(key) = key(name) else {
        return fail(ERROR_INVALID_NAME);
    };
    let mut namespace = state.session.mailslots.lock().expect("mailslot namespace");
    let Some(slot) = namespace.live(&key) else {
        return fail(2);
    };
    let client = Arc::downgrade(&slot);
    drop(namespace);
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return fail(ERROR_NOT_ENOUGH_MEMORY);
    };
    objects.insert_handle(
        handle,
        GuestObject::Mailslot(Arc::new(Endpoint {
            kind: EndpointKind::Client(client),
        })),
    );
    Ok(handle)
}

fn endpoint(state: &ServicesState, handle: u64) -> Option<Arc<Endpoint>> {
    let objects = state.objects.lock().expect("guest object state");
    match objects.owned_handle(handle, state.process_id) {
        Some(GuestObject::Mailslot(endpoint)) => Some(Arc::clone(endpoint)),
        _ => None,
    }
}

/// Whether the server queue represented by a parked mailslot read currently
/// has a datagram. The namespace is the ownership index; the reading handle
/// keeps its slot alive, so a live weak entry is sufficient here.
pub(super) fn read_ready(state: &ServicesState, slot_id: u64) -> bool {
    state
        .session
        .mailslots
        .lock()
        .expect("mailslot namespace")
        .servers
        .values()
        .filter_map(Weak::upgrade)
        .any(|slot| slot.id == slot_id && !slot.queue.lock().expect("mailslot queue").is_empty())
}

/// WriteFile/ReadFile on a mailslot handle. Writes are complete datagrams;
/// reads consume exactly one datagram and a short buffer leaves it queued.
#[allow(clippy::too_many_arguments)]
pub(super) fn transfer(
    state: &Arc<ServicesState>,
    teb: u64,
    memory: &mut GuestMemory,
    endpoint: Arc<Endpoint>,
    buffer: u64,
    count: usize,
    transferred_out: u64,
    overlapped: u64,
    writing: bool,
) -> Outcome<u64> {
    if overlapped != 0 {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    if transferred_out == 0 || memory.check_write(transferred_out, 4).is_err() {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    memory
        .write_u32(transferred_out, 0)
        .map_err(ExitReason::MemoryFault)?;
    if writing {
        if endpoint.server_slot().is_some() {
            return state.fail(teb, ERROR_ACCESS_DENIED, 0);
        }
        let EndpointKind::Client(server) = &endpoint.kind else {
            unreachable!()
        };
        let mut bytes = vec![0; count];
        if count != 0 && memory.read_bytes(buffer, &mut bytes).is_err() {
            return state.fail(teb, ERROR_NOACCESS, 0);
        }
        let Some(slot) = server.upgrade() else {
            return state.fail(teb, ERROR_BROKEN_PIPE, 0);
        };
        if slot.max_message != 0 && count > slot.max_message as usize {
            return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
        }
        if count > MAX_MESSAGE {
            return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
        }
        {
            let mut queue = slot.queue.lock().expect("mailslot queue");
            let mut queued = slot.queued_bytes.lock().expect("mailslot byte count");
            if queue.len() >= MAX_MESSAGES || *queued + count > MAX_QUEUE_BYTES {
                return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
            }
            queue.push_back(bytes);
            *queued += count;
        }
        memory
            .write_u32(transferred_out, count as u32)
            .map_err(ExitReason::MemoryFault)?;
        state.hooks.signal();
        return Ok(1);
    }

    let Some(slot) = endpoint.server_slot() else {
        return state.fail(teb, ERROR_ACCESS_DENIED, 0);
    };
    // Keep the queue locked across the empty check and waiter publication.
    // A writer cannot enqueue and signal between those two steps, so parallel
    // workers cannot lose this wakeup. The same serialization makes datagram
    // consumption atomic when several server handles read concurrently.
    let mut queue = slot.queue.lock().expect("mailslot queue");
    if queue.front().is_none() {
        let timeout = *slot.timeout.lock().expect("mailslot timeout");
        if timeout == 0 {
            return state.fail(teb, ERROR_SEM_TIMEOUT, 0);
        }
        if !state.hooks.is_attached() {
            return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
        }
        let now = state.clock.performance_count();
        let mut table = state.threads.lock().expect("guest thread table");
        if let Some(Pending::Mailslot {
            deadline: Some(deadline),
            ..
        }) = table.waits.get(&teb)
            && now >= *deadline
        {
            table.waits.remove(&teb);
            return state.fail(teb, ERROR_SEM_TIMEOUT, 0);
        }
        let deadline = if timeout == MAILSLOT_WAIT_FOREVER {
            None
        } else {
            table
                .waits
                .get(&teb)
                .and_then(|wait| match wait {
                    Pending::Mailslot { deadline, .. } => *deadline,
                    _ => None,
                })
                .or_else(|| state.deadline(timeout))
        };
        table.waits.insert(
            teb,
            Pending::Mailslot {
                deadline,
                slot: slot.id,
            },
        );
        return Err(ExitReason::GuestBlocked);
    }

    // The retry that observes a datagram completes this service call one way
    // or another, so clear the parked wait before validation or memory errors.
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    let message_len = queue.front().expect("nonempty mailslot queue").len();
    if message_len > count {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    if message_len != 0 {
        if memory.check_write(buffer, message_len).is_err() {
            return state.fail(teb, ERROR_NOACCESS, 0);
        }
        memory
            .write_bytes(buffer, queue.front().expect("nonempty mailslot queue"))
            .map_err(ExitReason::MemoryFault)?;
    }
    memory
        .write_u32(transferred_out, message_len as u32)
        .map_err(ExitReason::MemoryFault)?;
    let message = queue.pop_front().expect("nonempty mailslot queue");
    debug_assert_eq!(message.len(), message_len);
    *slot.queued_bytes.lock().expect("mailslot byte count") -= message_len;
    drop(queue);
    state.hooks.signal();
    Ok(1)
}

pub fn get_mailslot_info(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    max_out: u64,
    next_out: u64,
    count_out: u64,
    timeout_out: u64,
) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle) else {
        return ctx.state.fail(ctx.teb, ERROR_INVALID_HANDLE, false);
    };
    let Some(slot) = endpoint.server_slot() else {
        return ctx.state.fail(ctx.teb, ERROR_INVALID_HANDLE, false);
    };
    let queue = slot.queue.lock().expect("mailslot queue");
    for address in [max_out, next_out, count_out, timeout_out] {
        if address != 0 && ctx.memory.check_write(address, 4).is_err() {
            return ctx.state.fail(ctx.teb, ERROR_NOACCESS, false);
        }
    }
    for (address, value) in [
        (max_out, slot.max_message),
        (
            next_out,
            queue
                .front()
                .map_or(MAILSLOT_NO_MESSAGE, |message| message.len() as u32),
        ),
        (count_out, queue.len() as u32),
        (timeout_out, *slot.timeout.lock().expect("mailslot timeout")),
    ] {
        if address != 0 {
            ctx.memory
                .write_u32(address, value)
                .map_err(ExitReason::MemoryFault)?;
        }
    }
    Ok(true)
}

pub fn set_mailslot_info(ctx: &mut ServiceContext<'_>, handle: u64, timeout: u32) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle) else {
        return ctx.state.fail(ctx.teb, ERROR_INVALID_HANDLE, false);
    };
    let Some(slot) = endpoint.server_slot() else {
        return ctx.state.fail(ctx.teb, ERROR_INVALID_HANDLE, false);
    };
    *slot.timeout.lock().expect("mailslot timeout") = timeout;
    ctx.state.hooks.signal();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_ready_follows_the_exact_slot_queue() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let first = Arc::new(Slot {
            id: NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed),
            max_message: 0,
            timeout: Mutex::new(0),
            queue: Mutex::new(VecDeque::new()),
            queued_bytes: Mutex::new(0),
        });
        let second = Arc::new(Slot {
            id: NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed),
            max_message: 0,
            timeout: Mutex::new(0),
            queue: Mutex::new(VecDeque::new()),
            queued_bytes: Mutex::new(0),
        });
        {
            let mut namespace = state.session.mailslots.lock().unwrap();
            namespace
                .servers
                .insert("first".into(), Arc::downgrade(&first));
            namespace
                .servers
                .insert("second".into(), Arc::downgrade(&second));
        }
        assert!(!read_ready(&state, first.id));
        second.queue.lock().unwrap().push_back(vec![1]);
        assert!(!read_ready(&state, first.id));
        first.queue.lock().unwrap().push_back(Vec::new());
        assert!(read_ready(&state, first.id));
        assert!(!read_ready(&state, u64::MAX));
    }
}
