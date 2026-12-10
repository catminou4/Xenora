// SPDX-License-Identifier: GPL-3.0-or-later

//! Local named pipes. Names live in the session and each instance owns two
//! bounded directional queues. Client handles belong to one connection epoch.
//! See Microsoft Learn: CreateNamedPipeW, ConnectNamedPipe, DisconnectNamedPipe,
//! WaitNamedPipeW, PeekNamedPipe and SetNamedPipeHandleState.

use super::{GuestObject, ServicesState, threads::Pending};
use crate::{cpu::ExitReason, memory::GuestMemory, runtime::ServiceContext};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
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
    if access == 0
        || open_mode & !(3 | 0x0008_0000) != 0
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
    if disposition != 3 || flags & !0x80 != 0 || access & !0xc000_0000 != 0 || access == 0 {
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

pub fn connect_named_pipe(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    overlapped: u64,
) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle).filter(|end| end.server) else {
        return ctx.state.fail(ctx.teb, 6, false);
    };
    if overlapped != 0 {
        return ctx.state.fail(ctx.teb, 50, false);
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
    Err(ExitReason::GuestBlocked)
}

pub fn disconnect_named_pipe(ctx: &mut ServiceContext<'_>, handle: u64) -> Outcome<bool> {
    let Some(endpoint) = endpoint(ctx.state, handle).filter(|end| end.server) else {
        return ctx.state.fail(ctx.teb, 6, false);
    };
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
        });
    Err(ExitReason::GuestBlocked)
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

#[allow(clippy::too_many_arguments)]
pub(super) fn transfer(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    end: &Endpoint,
    buffer: u64,
    count: usize,
    transferred_out: u64,
    overlapped: u64,
    writing: bool,
) -> Outcome<u64> {
    if overlapped != 0 {
        return state.fail(teb, 50, 0);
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
        Err(ERROR_PIPE_BUSY) if state.hooks.is_attached() => Err(ExitReason::GuestBlocked),
        Err(ERROR_PIPE_BUSY) => state.fail(teb, 50, 0),
        Err(error) => state.fail(teb, error, 0),
    }
}
