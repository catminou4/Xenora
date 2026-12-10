// SPDX-License-Identifier: GPL-3.0-or-later

//! Local named pipes. Names live in the session and each instance owns two
//! bounded directional queues. Client handles belong to one connection epoch.
//! See Microsoft Learn: CreateNamedPipeW, ConnectNamedPipe, DisconnectNamedPipe,
//! WaitNamedPipeW, PeekNamedPipe and SetNamedPipeHandleState.

use super::{GuestObject, ServicesState, iocp::FileCompletion, threads::Pending};
use crate::{cpu::ExitReason, memory::GuestMemory, runtime::ServiceContext};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const INVALID_HANDLE: u64 = u64::MAX;
const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_NO_DATA: u32 = 232;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_PIPE_BUSY: u32 = 231;
const MAX_INSTANCES: usize = 128;
const MAX_QUEUE: usize = 1024 * 1024;
const MAX_MESSAGES: usize = 65536;
const DEFAULT_QUEUE: usize = 4096;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

type Outcome<T> = Result<T, ExitReason>;

#[derive(Default)]
pub(super) struct PipeNamespace {
    servers: BTreeMap<String, Vec<Weak<Endpoint>>>,
    instances: Vec<Weak<Instance>>,
}

#[derive(Default)]
struct Queue {
    bytes: VecDeque<u8>,
    messages: VecDeque<usize>,
}

impl Queue {
    fn consume(&mut self, count: usize) {
        drop(self.bytes.drain(..count));
        let mut remaining = count;
        while remaining != 0 {
            let Some(front) = self.messages.front_mut() else {
                break;
            };
            let taken = remaining.min(*front);
            *front -= taken;
            remaining -= taken;
            if *front == 0 {
                self.messages.pop_front();
            }
        }
    }
}

struct Connection {
    epoch: u64,
    connected: bool,
    waiting_for_client: bool,
    just_disconnected: bool,
    client_open: bool,
    server_open: bool,
    client_read: bool,
    client_write: bool,
    inbound: Queue,
    outbound: Queue,
}

struct Instance {
    id: u64,
    access: u32,
    message: bool,
    instances: u32,
    in_capacity: usize,
    out_capacity: usize,
    default_timeout: u32,
    connection: Mutex<Connection>,
}

pub(super) struct Endpoint {
    instance: Arc<Instance>,
    server: bool,
    epoch: u64,
    readable: bool,
    writable: bool,
    overlapped: bool,
    completion: Mutex<Option<FileCompletion>>,
    mode: Mutex<u32>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mut connection = self
            .instance
            .connection
            .lock()
            .expect("named pipe connection");
        if self.server {
            connection.server_open = false;
            connection.inbound = Queue::default();
        } else if self.epoch == connection.epoch {
            connection.client_open = false;
            connection.outbound = Queue::default();
        }
    }
}

impl Endpoint {
    fn check<'a>(
        &self,
        connection: &'a mut Connection,
        writing: bool,
    ) -> Result<(&'a mut Queue, bool, usize), u32> {
        if (writing && !self.writable) || (!writing && !self.readable) {
            return Err(5);
        }
        if !connection.connected || (!self.server && self.epoch != connection.epoch) {
            return Err(ERROR_PIPE_NOT_CONNECTED);
        }
        let peer = if self.server {
            connection.client_open
                && if writing {
                    connection.client_read
                } else {
                    connection.client_write
                }
        } else {
            connection.server_open
        };
        let (queue, capacity) = if self.server == writing {
            (&mut connection.outbound, self.instance.out_capacity)
        } else {
            (&mut connection.inbound, self.instance.in_capacity)
        };
        Ok((queue, peer, capacity))
    }

    pub(super) fn readable(&self) -> bool {
        self.readable
    }

    pub(super) fn writable(&self) -> bool {
        self.writable
    }

    pub(super) fn overlapped(&self) -> bool {
        self.overlapped
    }

    pub(super) fn completion(&self) -> Option<FileCompletion> {
        self.completion
            .lock()
            .expect("named pipe completion association")
            .clone()
    }

    pub(super) fn set_completion(&self, completion: FileCompletion) -> bool {
        let mut current = self
            .completion
            .lock()
            .expect("named pipe completion association");
        if current.is_some() {
            return false;
        }
        *current = Some(completion);
        true
    }

    pub(super) fn connected(&self) -> bool {
        self.instance
            .connection
            .lock()
            .expect("named pipe connection")
            .connected
    }

    pub(super) fn read(&self, limit: usize, peek: bool) -> Result<(Vec<u8>, usize, usize), u32> {
        let mode = *self.mode.lock().expect("named pipe mode");
        let mut connection = self
            .instance
            .connection
            .lock()
            .expect("named pipe connection");
        let (queue, peer, _) = self.check(&mut connection, false)?;
        if queue.bytes.is_empty() && !peer {
            return Err(ERROR_BROKEN_PIPE);
        }
        if queue.bytes.is_empty() && !peek && limit != 0 {
            return Err(if mode & 1 != 0 {
                ERROR_NO_DATA
            } else {
                ERROR_PIPE_BUSY
            });
        }
        let total = queue.bytes.len();
        let message = if self.instance.message && (peek || mode & 2 != 0) {
            queue.messages.front().copied().unwrap_or(0)
        } else {
            total
        };
        let take = message.min(limit);
        let bytes = queue.bytes.iter().take(take).copied().collect();
        if !peek {
            queue.consume(take);
        }
        Ok((
            bytes,
            total,
            if self.instance.message && (peek || mode & 2 != 0) {
                message - take
            } else {
                0
            },
        ))
    }

    pub(super) fn write(&self, bytes: &[u8]) -> Result<usize, u32> {
        let mode = *self.mode.lock().expect("named pipe mode");
        let mut connection = self
            .instance
            .connection
            .lock()
            .expect("named pipe connection");
        let (queue, peer, capacity) = self.check(&mut connection, true)?;
        if !peer {
            return Err(ERROR_BROKEN_PIPE);
        }
        if bytes.len() > capacity {
            return Err(8);
        }
        if queue.bytes.len() + bytes.len() > capacity
            || (self.instance.message && !bytes.is_empty() && queue.messages.len() >= MAX_MESSAGES)
        {
            return Err(if mode & 1 != 0 {
                ERROR_NO_DATA
            } else {
                ERROR_PIPE_BUSY
            });
        }
        queue.bytes.extend(bytes);
        if self.instance.message && !bytes.is_empty() {
            queue.messages.push_back(bytes.len());
        }
        Ok(bytes.len())
    }
}

pub(super) fn key(name: &str) -> Option<String> {
    let key = name.to_lowercase();
    let suffix = key.strip_prefix("\\\\.\\pipe\\")?;
    if suffix.is_empty()
        || name.encode_utf16().count() > 256
        || suffix.contains('\\')
        || suffix.contains('/')
        || suffix.chars().any(char::is_control)
    {
        return None;
    }
    Some(key)
}

fn name(ctx: &ServiceContext<'_>, address: u64, wide: bool) -> Outcome<Option<String>> {
    let name = if wide {
        super::files::read_guest_path(ctx.memory, address)
    } else {
        super::files::read_guest_path_a(ctx.memory, address)
    }
    .map_err(ExitReason::MemoryFault)?;
    Ok(name.as_deref().and_then(key))
}

fn endpoint(state: &ServicesState, handle: u64) -> Option<Arc<Endpoint>> {
    let objects = state.objects.lock().expect("guest object state");
    if !objects.has_pipe_reference(handle, state.process_id) {
        return None;
    }
    match objects.handles.get(&handle) {
        Some(GuestObject::NamedPipe(endpoint)) => Some(Arc::clone(endpoint)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn create(
    ctx: &mut ServiceContext<'_>,
    address: u64,
    open_mode: u32,
    pipe_mode: u32,
    instances: u32,
    out_buffer: u32,
    in_buffer: u32,
    timeout: u32,
    security: u64,
    wide: bool,
) -> Outcome<u64> {
    let state = ctx.state;
    let fail = |error| state.fail(ctx.teb, error, INVALID_HANDLE);
    let Some(key) = name(ctx, address, wide)? else {
        return fail(123);
    };
    let access = open_mode & 3;
    let overlapped = open_mode & FILE_FLAG_OVERLAPPED != 0;
    if access == 0
        || open_mode & !(3 | 0x0008_0000 | FILE_FLAG_OVERLAPPED) != 0
        || pipe_mode & !15 != 0
        || (pipe_mode & 2 != 0 && pipe_mode & 4 == 0)
        || !(1..=255).contains(&instances)
        || in_buffer > MAX_QUEUE as u32
        || out_buffer > MAX_QUEUE as u32
    {
        return fail(87);
    }
    if security != 0 {
        let descriptor = security.checked_add(8).ok_or(ExitReason::MemoryFault(
            crate::memory::MemoryError::Overflow,
        ))?;
        if ctx
            .memory
            .read_u64(descriptor)
            .map_err(ExitReason::MemoryFault)?
            != 0
        {
            return fail(50);
        }
    }
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return fail(8);
    };
    let mut namespace = state.session.pipes.lock().expect("named pipe namespace");
    for servers in namespace.servers.values_mut() {
        servers.retain(|entry| entry.strong_count() != 0);
    }
    namespace.servers.retain(|_, servers| !servers.is_empty());
    namespace
        .instances
        .retain(|instance| instance.strong_count() != 0);
    if namespace.instances.len() >= MAX_INSTANCES {
        return fail(8);
    }
    let servers = namespace.servers.entry(key).or_default();
    if !servers.is_empty() && open_mode & 0x0008_0000 != 0 {
        return fail(5);
    }
    if let Some(first) = servers.first().and_then(Weak::upgrade) {
        let instance = &first.instance;
        if instance.access != access
            || instance.message != (pipe_mode & 4 != 0)
            || instance.instances != instances
        {
            return fail(5);
        }
    }
    if servers.len() >= instances as usize {
        return fail(ERROR_PIPE_BUSY);
    }
    let capacity = |value| {
        if value == 0 {
            DEFAULT_QUEUE
        } else {
            value as usize
        }
    };
    let server = Arc::new(Endpoint {
        instance: Arc::new(Instance {
            id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            access,
            message: pipe_mode & 4 != 0,
            instances,
            in_capacity: capacity(in_buffer),
            out_capacity: capacity(out_buffer),
            default_timeout: if timeout == 0 { 50 } else { timeout },
            connection: Mutex::new(Connection {
                epoch: 0,
                connected: false,
                waiting_for_client: false,
                just_disconnected: false,
                client_open: false,
                server_open: true,
                client_read: false,
                client_write: false,
                inbound: Queue::default(),
                outbound: Queue::default(),
            }),
        }),
        server: true,
        epoch: 0,
        readable: access & 1 != 0,
        writable: access & 2 != 0,
        overlapped,
        completion: Mutex::new(None),
        mode: Mutex::new(pipe_mode & 3),
    });
    servers.push(Arc::downgrade(&server));
    namespace.instances.push(Arc::downgrade(&server.instance));
    objects.insert_handle(handle, GuestObject::NamedPipe(server));
    objects.pipe_ref_add(handle);
    state.hooks.signal();
    Ok(handle)
}

#[allow(clippy::too_many_arguments)]
pub fn create_named_pipe_a(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    open_mode: u32,
    pipe_mode: u32,
    instances: u32,
    out_buffer: u32,
    in_buffer: u32,
    timeout: u32,
    security: u64,
) -> Outcome<u64> {
    create(
        ctx, name, open_mode, pipe_mode, instances, out_buffer, in_buffer, timeout, security, false,
    )
}
#[allow(clippy::too_many_arguments)]
pub fn create_named_pipe_w(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    open_mode: u32,
    pipe_mode: u32,
    instances: u32,
    out_buffer: u32,
    in_buffer: u32,
    timeout: u32,
    security: u64,
) -> Outcome<u64> {
    create(
        ctx, name, open_mode, pipe_mode, instances, out_buffer, in_buffer, timeout, security, true,
    )
}

pub(super) fn open(
    state: &ServicesState,
    teb: u64,
    name: &str,
    access: u32,
    disposition: u32,
    flags: u32,
) -> Outcome<u64> {
    let fail = |error| state.fail(teb, error, INVALID_HANDLE);
    let overlapped = flags & FILE_FLAG_OVERLAPPED != 0;
    if disposition != 3
        || flags & !(0x80 | FILE_FLAG_OVERLAPPED) != 0
        || access & !0xc000_0000 != 0
        || access == 0
    {
        return fail(87);
    }
    let Some(key) = key(name) else {
        return fail(123);
    };
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return fail(8);
    };
    let namespace = state.session.pipes.lock().expect("named pipe namespace");
    let Some(servers) = namespace.servers.get(&key) else {
        return fail(2);
    };
    let readable = access & 0x8000_0000 != 0;
    let writable = access & 0x4000_0000 != 0;
    let mut exists = false;
    for server in servers.iter().filter_map(Weak::upgrade) {
        exists = true;
        if (readable && !server.writable) || (writable && !server.readable) {
            return fail(5);
        }
        let mut connection = server
            .instance
            .connection
            .lock()
            .expect("named pipe connection");
        if connection.connected {
            continue;
        }
        let Some(epoch) = connection.epoch.checked_add(1) else {
            return fail(8);
        };
        connection.epoch = epoch;
        connection.connected = true;
        connection.just_disconnected = false;
        connection.client_open = true;
        connection.client_read = readable;
        connection.client_write = writable;
        let client = Arc::new(Endpoint {
            instance: Arc::clone(&server.instance),
            server: false,
            epoch: connection.epoch,
            readable,
            writable,
            overlapped,
            completion: Mutex::new(None),
            mode: Mutex::new(0),
        });
        objects.insert_handle(handle, GuestObject::NamedPipe(client));
        objects.pipe_ref_add(handle);
        drop(connection);
        state.hooks.signal();
        return Ok(handle);
    }
    fail(if exists { ERROR_PIPE_BUSY } else { 2 })
}

/// Whether the exact server instance a blocking ConnectNamedPipe captured
/// has entered a connected client epoch.
pub(super) fn connect_ready(state: &ServicesState, instance_id: u64) -> bool {
    state
        .session
        .pipes
        .lock()
        .expect("named pipe namespace")
        .instances
        .iter()
        .filter_map(Weak::upgrade)
        .any(|instance| {
            instance.id == instance_id
                && instance
                    .connection
                    .lock()
                    .expect("named pipe connection")
                    .connected
        })
}

pub fn connect_named_pipe(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    overlapped: u64,
) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle).filter(|end| end.server) else {
        return ctx.state.fail(ctx.teb, 6, false);
    };
    if overlapped != 0 {
        if !endpoint.overlapped() {
            return ctx.state.fail(ctx.teb, 87, false);
        }
        if endpoint.connected() {
            return ctx.state.fail(ctx.teb, ERROR_PIPE_CONNECTED, false);
        }
        return match super::async_io::arm_pipe_connect(
            &Arc::clone(ctx.state),
            ctx.teb,
            ctx.memory,
            handle,
            endpoint,
            overlapped,
        ) {
            Ok(()) => ctx
                .state
                .fail(ctx.teb, super::async_io::ERROR_IO_PENDING, false),
            Err(error) => ctx.state.fail(ctx.teb, error, false),
        };
    }
    let nonblocking = *endpoint.mode.lock().expect("named pipe mode") & 1 != 0;
    let mut connection = endpoint
        .instance
        .connection
        .lock()
        .expect("named pipe connection");
    if connection.connected {
        if connection.waiting_for_client {
            connection.waiting_for_client = false;
            return Ok(true);
        }
        return ctx.state.fail(
            ctx.teb,
            if connection.client_open {
                ERROR_PIPE_CONNECTED
            } else {
                ERROR_NO_DATA
            },
            false,
        );
    }
    // The first PIPE_NOWAIT connect after a disconnect makes the existing
    // instance available and reports success. Until a new client opens it,
    // later connect attempts report ERROR_PIPE_LISTENING.
    if nonblocking {
        if std::mem::take(&mut connection.just_disconnected) {
            return Ok(true);
        }
        return ctx.state.fail(ctx.teb, 536, false);
    }
    if !ctx.state.hooks.is_attached() {
        return ctx.state.fail(ctx.teb, 50, false);
    }
    connection.just_disconnected = false;
    connection.waiting_for_client = true;
    drop(connection);
    ctx.state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .insert(
            ctx.teb,
            Pending::PipeConnect {
                instance: endpoint.instance.id,
            },
        );
    ctx.state.hooks.signal();
    Err(ExitReason::GuestBlocked)
}

pub fn disconnect_named_pipe(ctx: &mut ServiceContext<'_>, handle: u64) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle).filter(|end| end.server) else {
        return ctx.state.fail(ctx.teb, 6, false);
    };
    // A retrying connect first clears its previous parked marker. If it still
    // cannot complete, the marker is published again before GuestBlocked.
    ctx.state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&ctx.teb);
    let mut connection = endpoint
        .instance
        .connection
        .lock()
        .expect("named pipe connection");
    if !connection.connected {
        return ctx.state.fail(ctx.teb, ERROR_PIPE_NOT_CONNECTED, false);
    }
    connection.connected = false;
    connection.waiting_for_client = false;
    connection.just_disconnected = true;
    connection.client_open = false;
    connection.inbound = Queue::default();
    connection.outbound = Queue::default();
    drop(connection);
    ctx.state.hooks.signal();
    Ok(true)
}

fn wait(ctx: &mut ServiceContext<'_>, address: u64, timeout: u32, wide: bool) -> Outcome<bool> {
    let state = ctx.state;
    let teb = ctx.teb;
    let Some(key) = name(ctx, address, wide)? else {
        return state.fail(teb, 123, false);
    };
    let mut table = state.threads.lock().expect("guest thread table");
    if let Some(Pending::NamedPipe {
        deadline: Some(deadline),
        ..
    }) = table.waits.get(&teb)
        && state.clock.performance_count() >= *deadline
    {
        table.waits.remove(&teb);
        return state.fail(teb, 121, false);
    }
    let namespace = state.session.pipes.lock().expect("named pipe namespace");
    let mut default_timeout = None;
    if let Some(servers) = namespace.servers.get(&key) {
        for server in servers.iter().filter_map(Weak::upgrade) {
            default_timeout = Some(server.instance.default_timeout);
            if !server
                .instance
                .connection
                .lock()
                .expect("named pipe connection")
                .connected
            {
                table.waits.remove(&teb);
                return Ok(true);
            }
        }
    }
    let Some(default_timeout) = default_timeout else {
        table.waits.remove(&teb);
        return state.fail(teb, 2, false);
    };
    if !state.hooks.is_attached() {
        return state.fail(teb, 121, false);
    }
    let timeout = if timeout == 0 {
        default_timeout
    } else {
        timeout
    };
    table
        .waits
        .entry(teb)
        .or_insert_with(|| Pending::NamedPipe {
            deadline: state.deadline(timeout),
            key: key.clone(),
        });
    Err(ExitReason::GuestBlocked)
}

/// Whether a server instance for the exact pipe name a waiter captured is
/// currently available for a client connection.
pub(super) fn wait_ready(state: &ServicesState, key: &str) -> bool {
    state
        .session
        .pipes
        .lock()
        .expect("named pipe namespace")
        .servers
        .get(key)
        .into_iter()
        .flatten()
        .filter_map(Weak::upgrade)
        .any(|server| {
            !server
                .instance
                .connection
                .lock()
                .expect("named pipe connection")
                .connected
        })
}

pub fn wait_named_pipe_a(ctx: &mut ServiceContext<'_>, name: u64, timeout: u32) -> Outcome<bool> {
    wait(ctx, name, timeout, false)
}
pub fn wait_named_pipe_w(ctx: &mut ServiceContext<'_>, name: u64, timeout: u32) -> Outcome<bool> {
    wait(ctx, name, timeout, true)
}

pub fn set_named_pipe_handle_state(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    mode: u64,
    collection: u64,
    timeout: u64,
) -> Outcome<bool> {
    if collection != 0 || timeout != 0 {
        return ctx.state.fail(ctx.teb, 50, false);
    }
    if let Some(endpoint) = endpoint(ctx.state, handle) {
        if mode != 0 {
            let value = ctx.memory.read_u32(mode).map_err(ExitReason::MemoryFault)?;
            if value & !3 != 0 || (value & 2 != 0 && !endpoint.instance.message) {
                return ctx.state.fail(ctx.teb, 87, false);
            }
            *endpoint.mode.lock().expect("named pipe mode") = value;
        }
        return Ok(true);
    }
    let objects = ctx.state.objects.lock().expect("guest object state");
    if !objects.has_pipe_reference(handle, ctx.state.process_id) {
        return ctx.state.fail(ctx.teb, 6, false);
    }
    if let Some(GuestObject::Pipe { state, .. }) = objects.handles.get(&handle) {
        if mode != 0 {
            let value = ctx.memory.read_u32(mode).map_err(ExitReason::MemoryFault)?;
            if value & !3 != 0 || value == 3 {
                return ctx.state.fail(ctx.teb, 87, false);
            }
            if value & 2 != 0 {
                return ctx.state.fail(ctx.teb, 50, false);
            }
            state.lock().expect("pipe state").wait_mode = value;
        }
        return Ok(true);
    }
    ctx.state.fail(ctx.teb, 6, false)
}

fn close_pipe_client_handle(state: &ServicesState, handle: u64) {
    if handle == INVALID_HANDLE || handle == 0 {
        return;
    }
    state
        .objects
        .lock()
        .expect("guest object state")
        .close_pipe_handle(handle);
    state.hooks.signal();
}

fn finish_pipe_call(
    state: &ServicesState,
    teb: u64,
    handle: u64,
    error: Option<u32>,
    value: bool,
) -> Outcome<bool> {
    close_pipe_client_handle(state, handle);
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    super::async_io::clear_sync_io_wait(state, teb);
    if let Some(error) = error {
        state.fail(teb, error, false)
    } else {
        Ok(value)
    }
}

fn pipe_default_timeout(state: &ServicesState, key: &str) -> Option<u32> {
    let namespace = state.session.pipes.lock().expect("named pipe namespace");
    namespace.servers.get(key).and_then(|servers| {
        servers
            .iter()
            .filter_map(Weak::upgrade)
            .next()
            .map(|server| server.instance.default_timeout)
    })
}

/// CallNamedPipeA/W: wait for an instance, open a write/read client,
/// transact one message pair and close that client. The scheduler-visible
/// state machine keeps the client handle and write phase across retries, so
/// the open and request are not duplicated.
#[allow(clippy::too_many_arguments)]
fn call_named_pipe(
    ctx: &mut ServiceContext<'_>,
    address: u64,
    in_buffer: u64,
    in_count: u32,
    out_buffer: u64,
    out_count: u32,
    bytes_read: u64,
    timeout: u32,
    wide: bool,
) -> Outcome<bool> {
    let state = ctx.state;
    let teb = ctx.teb;
    {
        let memory = &mut *ctx.memory;
        if bytes_read == 0 {
            return state.fail(teb, 87, false);
        }
        if memory.check_write(bytes_read, 4).is_err() {
            return state.fail(teb, 998, false);
        }
        let out_count = out_count as usize;
        if in_count as usize > MAX_QUEUE || out_count > MAX_QUEUE {
            return state.fail(teb, 8, false);
        }
        if out_count != 0 && memory.check_write(out_buffer, out_count).is_err() {
            return state.fail(teb, 998, false);
        }
    }
    let out_count = out_count as usize;
    let Some(key) = name(ctx, address, wide)? else {
        return state.fail(teb, 123, false);
    };
    let memory = &mut *ctx.memory;
    memory
        .write_u32(bytes_read, 0)
        .map_err(ExitReason::MemoryFault)?;

    let prior = state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    let (mut handle, mut written, mut deadline) = match prior {
        Some(Pending::PipeCall {
            handle,
            written,
            deadline,
            ..
        }) => (handle, written, deadline),
        _ => (0, false, None),
    };
    if super::async_io::take_sync_io_cancellation(state, teb) {
        close_pipe_client_handle(state, handle);
        super::async_io::clear_sync_io_wait(state, teb);
        return state.fail(teb, super::async_io::ERROR_OPERATION_ABORTED, false);
    }

    if handle == 0 {
        if deadline.is_none() {
            let timeout = if timeout == 0 {
                pipe_default_timeout(state, &key).unwrap_or(50)
            } else {
                timeout
            };
            deadline = state.deadline(timeout);
        }
        if timeout != 1
            && deadline.is_some_and(|deadline| state.clock.performance_count() >= deadline)
        {
            return state.fail(teb, 121, false);
        }
        let opened = open(state, teb, &key, 0xC000_0000, 3, 0)?;
        if opened == INVALID_HANDLE {
            let error = state.last_error(teb);
            if error != ERROR_PIPE_BUSY {
                return state.fail(teb, error, false);
            }
            // NMPWAIT_NOWAIT is the documented numeric value 1 for
            // CallNamedPipe: report the CreateFile failure immediately.
            if timeout == 1 {
                return state.fail(teb, ERROR_PIPE_BUSY, false);
            }
            if !state.hooks.is_attached() {
                return state.fail(teb, 121, false);
            }
            state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .insert(
                    teb,
                    Pending::PipeCall {
                        handle: 0,
                        written: false,
                        deadline,
                        key: key.clone(),
                        write_len: in_count as usize,
                    },
                );
            state.hooks.signal();
            return Err(ExitReason::GuestBlocked);
        }
        handle = opened;
        let Some(endpoint) = endpoint(state, handle) else {
            close_pipe_client_handle(state, handle);
            return state.fail(teb, 6, false);
        };
        if !endpoint.instance.message {
            close_pipe_client_handle(state, handle);
            return state.fail(teb, 87, false);
        }
        // CallNamedPipe uses message-read semantics even though a local
        // CreateFile client normally starts in byte-read mode.
        *endpoint.mode.lock().expect("named pipe mode") = 2;
    }

    let Some(endpoint) = endpoint(state, handle) else {
        return finish_pipe_call(state, teb, handle, Some(6), false);
    };
    if !written {
        let mut input = vec![0; in_count as usize];
        if in_count != 0 && memory.read_bytes(in_buffer, &mut input).is_err() {
            return finish_pipe_call(state, teb, handle, Some(998), false);
        }
        match endpoint.write(&input) {
            Ok(_) => written = true,
            Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) if state.hooks.is_attached() => {
                super::async_io::note_sync_io_wait(state, teb);
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(
                        teb,
                        Pending::PipeCall {
                            handle,
                            written: false,
                            deadline: None,
                            key: key.clone(),
                            write_len: in_count as usize,
                        },
                    );
                state.hooks.signal();
                return Err(ExitReason::GuestBlocked);
            }
            Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => {
                return finish_pipe_call(state, teb, handle, Some(50), false);
            }
            Err(error) => return finish_pipe_call(state, teb, handle, Some(error), false),
        }
    }

    match endpoint.read(out_count, false) {
        Ok((bytes, _, left)) => {
            if !bytes.is_empty() {
                memory
                    .write_bytes(out_buffer, &bytes)
                    .map_err(ExitReason::MemoryFault)?;
            }
            memory
                .write_u32(bytes_read, bytes.len() as u32)
                .map_err(ExitReason::MemoryFault)?;
            state.hooks.signal();
            finish_pipe_call(
                state,
                teb,
                handle,
                (left != 0).then_some(ERROR_MORE_DATA),
                true,
            )
        }
        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) if state.hooks.is_attached() => {
            super::async_io::note_sync_io_wait(state, teb);
            state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .insert(
                    teb,
                    Pending::PipeCall {
                        handle,
                        written,
                        deadline: None,
                        key: key.clone(),
                        write_len: in_count as usize,
                    },
                );
            state.hooks.signal();
            Err(ExitReason::GuestBlocked)
        }
        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => {
            finish_pipe_call(state, teb, handle, Some(50), false)
        }
        Err(error) => finish_pipe_call(state, teb, handle, Some(error), false),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn call_named_pipe_a(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    in_buffer: u64,
    in_count: u32,
    out_buffer: u64,
    out_count: u32,
    bytes_read: u64,
    timeout: u32,
) -> Outcome<bool> {
    call_named_pipe(
        ctx, name, in_buffer, in_count, out_buffer, out_count, bytes_read, timeout, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn call_named_pipe_w(
    ctx: &mut ServiceContext<'_>,
    name: u64,
    in_buffer: u64,
    in_count: u32,
    out_buffer: u64,
    out_count: u32,
    bytes_read: u64,
    timeout: u32,
) -> Outcome<bool> {
    call_named_pipe(
        ctx, name, in_buffer, in_count, out_buffer, out_count, bytes_read, timeout, true,
    )
}

/// Exact readiness for a CallNamedPipe open/write/read state. Connection and
/// lifetime errors count as progress because the service returns them rather
/// than remaining parked.
pub(super) fn call_ready(
    state: &ServicesState,
    handle: u64,
    written: bool,
    key: &str,
    write_len: usize,
) -> bool {
    if handle == 0 {
        return wait_ready(state, key);
    }
    let Some(endpoint) = endpoint(state, handle) else {
        return true;
    };
    let connection = endpoint
        .instance
        .connection
        .lock()
        .expect("named pipe connection");
    if !connection.connected || endpoint.epoch != connection.epoch || !connection.server_open {
        return true;
    }
    if written {
        return !connection.outbound.bytes.is_empty();
    }
    if write_len > endpoint.instance.in_capacity {
        return true;
    }
    connection.inbound.bytes.len() + write_len <= endpoint.instance.in_capacity
        && (!endpoint.instance.message
            || write_len == 0
            || connection.inbound.messages.len() < MAX_MESSAGES)
}

/// Whether a synchronous pipe transfer can transfer, fail or observe a closed
/// peer rather than remain blocked if retried now. Connection/lifetime errors
/// count as progress because the service returns them instead of parking again.
pub(super) fn transfer_ready(
    state: &ServicesState,
    instance_id: u64,
    server: bool,
    epoch: u64,
    writing: bool,
    write_len: usize,
) -> bool {
    state
        .session
        .pipes
        .lock()
        .expect("named pipe namespace")
        .instances
        .iter()
        .filter_map(Weak::upgrade)
        .any(|instance| {
            if instance.id != instance_id {
                return false;
            }
            let connection = instance.connection.lock().expect("named pipe connection");
            if !connection.connected || (!server && epoch != connection.epoch) {
                return true;
            }
            let peer = if server {
                connection.client_open
                    && if writing {
                        connection.client_read
                    } else {
                        connection.client_write
                    }
            } else {
                connection.server_open
            };
            let (queue, capacity) = if server == writing {
                (&connection.outbound, instance.out_capacity)
            } else {
                (&connection.inbound, instance.in_capacity)
            };
            if writing {
                !peer
                    || write_len > capacity
                    || (queue.bytes.len() + write_len <= capacity
                        && (!instance.message
                            || write_len == 0
                            || queue.messages.len() < MAX_MESSAGES))
            } else {
                !queue.bytes.is_empty() || !peer
            }
        })
}

/// Whether a synchronous transaction waiter can finish, fail, write or read
/// rather than remain blocked if retried now. Connection/lifetime errors count
/// as progress because the service returns them instead of parking again.
pub(super) fn transaction_ready(
    state: &ServicesState,
    instance_id: u64,
    server: bool,
    epoch: u64,
    written: bool,
    write_len: usize,
) -> bool {
    state
        .session
        .pipes
        .lock()
        .expect("named pipe namespace")
        .instances
        .iter()
        .filter_map(Weak::upgrade)
        .any(|instance| {
            if instance.id != instance_id {
                return false;
            }
            let connection = instance.connection.lock().expect("named pipe connection");
            if !connection.connected || (!server && epoch != connection.epoch) {
                return true;
            }
            let peer = if server {
                connection.client_open
                    && if written {
                        connection.client_write
                    } else {
                        connection.client_read
                    }
            } else {
                connection.server_open
            };
            if written {
                let queue = if server {
                    &connection.inbound
                } else {
                    &connection.outbound
                };
                !queue.bytes.is_empty() || !peer
            } else {
                if !peer
                    || write_len
                        > if server {
                            instance.out_capacity
                        } else {
                            instance.in_capacity
                        }
                {
                    return true;
                }
                let (queue, capacity) = if server {
                    (&connection.outbound, instance.out_capacity)
                } else {
                    (&connection.inbound, instance.in_capacity)
                };
                queue.bytes.len() + write_len <= capacity
                    && (!instance.message || write_len == 0 || queue.messages.len() < MAX_MESSAGES)
            }
        })
}

#[allow(clippy::too_many_arguments)]
pub fn transact_named_pipe(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    in_buffer: u64,
    in_count: u32,
    out_buffer: u64,
    out_count: u32,
    bytes_read: u64,
    overlapped: u64,
) -> Outcome<bool> {
    let state = ctx.state;
    let teb = ctx.teb;
    let memory = &mut *ctx.memory;
    let Some(endpoint) = endpoint(state, handle) else {
        return state.fail(teb, 6, false);
    };
    let message_mode = *endpoint.mode.lock().expect("named pipe mode") & 2 != 0;
    if !endpoint.instance.message || !message_mode || !endpoint.readable() || !endpoint.writable() {
        return state.fail(teb, 87, false);
    }
    if in_count as usize > MAX_QUEUE || out_count as usize > MAX_QUEUE {
        return state.fail(teb, 8, false);
    }
    if overlapped != 0 {
        if !endpoint.overlapped() {
            return state.fail(teb, 87, false);
        }
        return match super::async_io::arm_pipe_transact(
            state,
            teb,
            memory,
            handle,
            endpoint,
            in_buffer,
            in_count as usize,
            out_buffer,
            out_count as usize,
            overlapped,
        ) {
            Ok(()) => state.fail(teb, super::async_io::ERROR_IO_PENDING, false),
            Err(error) => state.fail(teb, error, false),
        };
    }
    if endpoint.overlapped() || bytes_read == 0 {
        return state.fail(teb, 87, false);
    }
    if memory.check_write(bytes_read, 4).is_err() {
        return state.fail(teb, 998, false);
    }
    memory
        .write_u32(bytes_read, 0)
        .map_err(ExitReason::MemoryFault)?;
    let out_count = out_count as usize;
    if out_count != 0 && memory.check_write(out_buffer, out_count).is_err() {
        return state.fail(teb, 998, false);
    }
    if super::async_io::take_sync_io_cancellation(state, teb) {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        super::async_io::clear_sync_io_wait(state, teb);
        return state.fail(teb, super::async_io::ERROR_OPERATION_ABORTED, false);
    }

    let written = {
        let table = state.threads.lock().expect("guest thread table");
        matches!(
            table.waits.get(&teb),
            Some(Pending::PipeTransaction { written: true, .. })
        )
    };
    if !written {
        let mut input = vec![0; in_count as usize];
        if in_count != 0 && memory.read_bytes(in_buffer, &mut input).is_err() {
            return state.fail(teb, 998, false);
        }
        match endpoint.write(&input) {
            Ok(_) => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(
                        teb,
                        Pending::PipeTransaction {
                            written: true,
                            instance: endpoint.instance.id,
                            server: endpoint.server,
                            epoch: endpoint.epoch,
                            write_len: in_count as usize,
                        },
                    );
                state.hooks.signal();
            }
            Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) if state.hooks.is_attached() => {
                super::async_io::note_sync_io_wait(state, teb);
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(
                        teb,
                        Pending::PipeTransaction {
                            written: false,
                            instance: endpoint.instance.id,
                            server: endpoint.server,
                            epoch: endpoint.epoch,
                            write_len: in_count as usize,
                        },
                    );
                state.hooks.signal();
                return Err(ExitReason::GuestBlocked);
            }
            Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => {
                return state.fail(teb, 50, false);
            }
            Err(error) => return state.fail(teb, error, false),
        }
    }

    let finish = |value: bool, error: Option<u32>| {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        super::async_io::clear_sync_io_wait(state, teb);
        if let Some(error) = error {
            state.fail(teb, error, false)
        } else {
            Ok(value)
        }
    };
    match endpoint.read(out_count, false) {
        Ok((bytes, _, left)) => {
            if !bytes.is_empty() {
                memory
                    .write_bytes(out_buffer, &bytes)
                    .map_err(ExitReason::MemoryFault)?;
            }
            memory
                .write_u32(bytes_read, bytes.len() as u32)
                .map_err(ExitReason::MemoryFault)?;
            state.hooks.signal();
            finish(true, (left != 0).then_some(ERROR_MORE_DATA))
        }
        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) if state.hooks.is_attached() => {
            super::async_io::note_sync_io_wait(state, teb);
            Err(ExitReason::GuestBlocked)
        }
        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => finish(false, Some(50)),
        Err(error) => finish(false, Some(error)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn transfer(
    state: &Arc<ServicesState>,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    end: Arc<Endpoint>,
    buffer: u64,
    count: usize,
    transferred_out: u64,
    overlapped: u64,
    writing: bool,
) -> Outcome<u64> {
    if overlapped != 0 {
        if !end.overlapped() {
            return state.fail(teb, 87, 0);
        }
        if (writing && !end.writable()) || (!writing && !end.readable()) {
            return state.fail(teb, 5, 0);
        }
        let armed = if writing {
            super::async_io::arm_pipe_write(
                state,
                teb,
                memory,
                handle,
                Arc::clone(&end),
                buffer,
                count,
                overlapped,
                0,
            )
        } else {
            super::async_io::arm_pipe_read(
                state,
                teb,
                memory,
                handle,
                Arc::clone(&end),
                buffer,
                count,
                overlapped,
                0,
            )
        };
        return match armed {
            Ok(()) => state.fail(teb, super::async_io::ERROR_IO_PENDING, 0),
            Err(error) => state.fail(teb, error, 0),
        };
    }
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    if super::async_io::take_sync_io_cancellation(state, teb) {
        super::async_io::clear_sync_io_wait(state, teb);
        return state.fail(teb, super::async_io::ERROR_OPERATION_ABORTED, 0);
    }
    if transferred_out == 0 || memory.check_write(transferred_out, 4).is_err() {
        return state.fail(teb, 998, 0);
    }
    memory
        .write_u32(transferred_out, 0)
        .map_err(ExitReason::MemoryFault)?;
    let result = if writing {
        let mut bytes = vec![0; count];
        if count != 0 && memory.read_bytes(buffer, &mut bytes).is_err() {
            return state.fail(teb, 998, 0);
        }
        end.write(&bytes).map(|n| (n, false))
    } else {
        if count != 0 && memory.check_write(buffer, count).is_err() {
            return state.fail(teb, 998, 0);
        }
        match end.read(count, false) {
            Ok((bytes, _, left)) => {
                if !bytes.is_empty() {
                    memory
                        .write_bytes(buffer, &bytes)
                        .map_err(ExitReason::MemoryFault)?;
                }
                Ok((bytes.len(), left != 0))
            }
            Err(error) => Err(error),
        }
    };
    match result {
        Ok((count, more)) => {
            super::async_io::clear_sync_io_wait(state, teb);
            memory
                .write_u32(transferred_out, count as u32)
                .map_err(ExitReason::MemoryFault)?;
            state.hooks.signal();
            if more {
                state.fail(teb, ERROR_MORE_DATA, 0)
            } else {
                Ok(1)
            }
        }
        Err(ERROR_PIPE_BUSY) if state.hooks.is_attached() => {
            super::async_io::note_sync_io_wait(state, teb);
            state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .insert(
                    teb,
                    Pending::PipeTransfer {
                        instance: end.instance.id,
                        server: end.server,
                        epoch: end.epoch,
                        writing,
                        write_len: if writing { count } else { 0 },
                    },
                );
            state.hooks.signal();
            Err(ExitReason::GuestBlocked)
        }
        result => {
            super::async_io::clear_sync_io_wait(state, teb);
            match result {
                Err(ERROR_PIPE_BUSY) => state.fail(teb, 50, 0),
                Err(error) => state.fail(teb, error, 0),
                Ok(_) => unreachable!("successful transfers returned above"),
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn transfer_ex(
    state: &Arc<ServicesState>,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    end: Arc<Endpoint>,
    buffer: u64,
    count: usize,
    overlapped: u64,
    completion_routine: u64,
    writing: bool,
) -> Outcome<u64> {
    if overlapped == 0 || !end.overlapped() {
        return state.fail(teb, 87, 0);
    }
    if (writing && !end.writable()) || (!writing && !end.readable()) {
        return state.fail(teb, 5, 0);
    }
    let armed = if writing {
        super::async_io::arm_pipe_write(
            state,
            teb,
            memory,
            handle,
            end,
            buffer,
            count,
            overlapped,
            completion_routine,
        )
    } else {
        super::async_io::arm_pipe_read(
            state,
            teb,
            memory,
            handle,
            end,
            buffer,
            count,
            overlapped,
            completion_routine,
        )
    };
    match armed {
        // ReadFileEx and WriteFileEx report successful submission, unlike the
        // plain forms which expose ERROR_IO_PENDING as a false return.
        Ok(()) => Ok(1),
        Err(error) => state.fail(teb, error, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_instance(state: &ServicesState) -> Arc<Instance> {
        let instance = Arc::new(Instance {
            id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            access: 3,
            message: true,
            instances: 1,
            in_capacity: 4,
            out_capacity: 4,
            default_timeout: 50,
            connection: Mutex::new(Connection {
                epoch: 1,
                connected: true,
                waiting_for_client: false,
                just_disconnected: false,
                client_open: true,
                server_open: true,
                client_read: true,
                client_write: true,
                inbound: Queue::default(),
                outbound: Queue::default(),
            }),
        });
        state
            .session
            .pipes
            .lock()
            .unwrap()
            .instances
            .push(Arc::downgrade(&instance));
        instance
    }

    #[test]
    fn transaction_ready_tracks_direction_capacity_and_data() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let instance = test_instance(&state);
        assert!(transaction_ready(&state, instance.id, true, 0, false, 4));
        assert!(transaction_ready(&state, instance.id, true, 0, false, 5));
        instance
            .connection
            .lock()
            .unwrap()
            .outbound
            .bytes
            .extend([1, 2, 3]);
        assert!(!transaction_ready(&state, instance.id, true, 0, false, 4));
        assert!(transaction_ready(&state, instance.id, true, 0, false, 1));

        assert!(!transaction_ready(&state, instance.id, true, 0, true, 1));
        instance
            .connection
            .lock()
            .unwrap()
            .inbound
            .bytes
            .push_back(9);
        assert!(transaction_ready(&state, instance.id, true, 0, true, 1));
        assert!(!transaction_ready(&state, u64::MAX, true, 0, true, 1));
    }

    #[test]
    fn transfer_ready_tracks_direction_capacity_and_data() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let instance = test_instance(&state);
        assert!(transfer_ready(&state, instance.id, true, 0, true, 4));
        instance
            .connection
            .lock()
            .unwrap()
            .outbound
            .bytes
            .extend([1, 2, 3]);
        assert!(!transfer_ready(&state, instance.id, true, 0, true, 4));
        assert!(transfer_ready(&state, instance.id, true, 0, true, 1));
        assert!(!transfer_ready(&state, instance.id, true, 0, false, 0));
        instance
            .connection
            .lock()
            .unwrap()
            .inbound
            .bytes
            .push_back(9);
        assert!(transfer_ready(&state, instance.id, true, 0, false, 0));
        assert!(!transfer_ready(&state, u64::MAX, true, 0, false, 0));
    }

    #[test]
    fn connect_ready_follows_the_exact_instance() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let instance = Arc::new(Instance {
            id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            access: 3,
            message: true,
            instances: 1,
            in_capacity: DEFAULT_QUEUE,
            out_capacity: DEFAULT_QUEUE,
            default_timeout: 50,
            connection: Mutex::new(Connection {
                epoch: 0,
                connected: false,
                waiting_for_client: true,
                just_disconnected: false,
                client_open: false,
                server_open: true,
                client_read: false,
                client_write: false,
                inbound: Queue::default(),
                outbound: Queue::default(),
            }),
        });
        state
            .session
            .pipes
            .lock()
            .unwrap()
            .instances
            .push(Arc::downgrade(&instance));
        assert!(!connect_ready(&state, instance.id));
        assert!(!connect_ready(&state, u64::MAX));
        instance.connection.lock().unwrap().connected = true;
        assert!(connect_ready(&state, instance.id));
    }
}
