// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic pending overlapped I/O operations.
//!
//! The registry is keyed by the guest `OVERLAPPED` address, exactly the token
//! whose lifetime Win32 delegates to the caller. Socket operations keep their
//! transport-specific table in `winsock.rs`; this table covers file-object
//! operations, beginning with named pipes, so completion, cancellation,
//! `GetOverlappedResult` and APC delivery share one state machine.

use super::iocp::FileCompletion;
use super::named_pipes::Endpoint;
use super::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ServicesState};
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) const ERROR_IO_PENDING: u32 = 997;
pub(crate) const ERROR_IO_INCOMPLETE: u32 = 996;
pub(crate) const ERROR_OPERATION_ABORTED: u32 = 995;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_NO_DATA: u32 = 232;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_WAIT_TIMEOUT: u32 = 258;
const OVERLAPPED_STATUS_PENDING: u64 = 0x103;
const MAX_PENDING_IO: usize = 128;
const MAX_PENDING_IO_PER_HANDLE: usize = 8;
const MAX_COMPLETED_IO: usize = 128;

pub(super) enum PendingOperation {
    Read {
        endpoint: Arc<Endpoint>,
        buffer: u64,
        count: usize,
    },
    Write {
        endpoint: Arc<Endpoint>,
        data: Vec<u8>,
    },
    Transact {
        endpoint: Arc<Endpoint>,
        data: Vec<u8>,
        buffer: u64,
        count: usize,
        written: bool,
    },
    Connect {
        endpoint: Arc<Endpoint>,
    },
}

struct PendingIo {
    handle: u64,
    owner_teb: u64,
    overlapped: u64,
    event: u64,
    completion: Option<FileCompletion>,
    completion_reserved: bool,
    completion_routine: u64,
    operation: PendingOperation,
    sequence: u64,
}

struct CompletedIo {
    handle: u64,
    status: u32,
    bytes: u32,
}

struct SyncIoWait {
    cancelled: bool,
}

#[derive(Default)]
pub(crate) struct AsyncIoState {
    pending: BTreeMap<u64, PendingIo>,
    completed: BTreeMap<u64, CompletedIo>,
    result_waits: BTreeMap<(u64, u64), Option<u64>>,
    sync_io: BTreeMap<u64, SyncIoWait>,
    next_sequence: u64,
}

fn overlapped_event_valid(state: &ServicesState, event: u64) -> bool {
    use super::GuestObject;
    use super::events::Waitable;
    if event == 0 {
        return true;
    }
    let objects = state.objects.lock().expect("guest object state");
    matches!(
        objects.handles.get(&(event & !1)),
        Some(GuestObject::Waitable { state: waitable, .. })
            if matches!(*waitable.lock().expect("guest waitable state"), Waitable::Event { .. })
    )
}

fn signal_overlapped_event(state: &ServicesState, event: u64, signaled: bool) {
    use super::GuestObject;
    use super::events::Waitable;
    let event = event & !1;
    if event == 0 {
        return;
    }
    let changed = {
        let objects = state.objects.lock().expect("guest object state");
        let Some(GuestObject::Waitable {
            state: waitable, ..
        }) = objects.handles.get(&event)
        else {
            return;
        };
        let mut waitable = waitable.lock().expect("guest waitable state");
        match &mut *waitable {
            Waitable::Event {
                signaled: current, ..
            } => {
                let changed = *current != signaled;
                *current = signaled;
                changed
            }
            _ => false,
        }
    };
    if changed {
        state.hooks.signal();
    }
}

#[allow(clippy::too_many_arguments)]
fn arm_operation(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    overlapped: u64,
    completion_routine: u64,
    operation: PendingOperation,
) -> Result<(), u32> {
    if overlapped == 0 || memory.check_write(overlapped, 32).is_err() {
        return Err(ERROR_NOACCESS);
    }
    let mut table = state.async_io();
    if table.pending.contains_key(&overlapped) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if table.pending.len() == MAX_PENDING_IO
        || table
            .pending
            .values()
            .filter(|operation| operation.handle == handle)
            .count()
            == MAX_PENDING_IO_PER_HANDLE
    {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let completion = match &operation {
        PendingOperation::Read { endpoint, .. }
        | PendingOperation::Write { endpoint, .. }
        | PendingOperation::Transact { endpoint, .. }
        | PendingOperation::Connect { endpoint } => endpoint.completion(),
    };
    let event = memory
        .read_u64(overlapped + 24)
        .map_err(|_| ERROR_NOACCESS)?;
    let event = if completion_routine != 0 {
        if completion.is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        0
    } else {
        if !overlapped_event_valid(state, event) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        event
    };
    let needs_packet = completion_routine == 0 && event & 1 == 0 && completion.is_some();
    let completion_reserved = completion.as_ref().is_some_and(|completion| {
        needs_packet && super::iocp::reserve_completion_packet(&completion.port)
    });
    if needs_packet && !completion_reserved {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    memory
        .write_u64(overlapped, OVERLAPPED_STATUS_PENDING)
        .map_err(|_| ERROR_NOACCESS)?;
    memory
        .write_u64(overlapped + 8, 0)
        .map_err(|_| ERROR_NOACCESS)?;
    signal_overlapped_event(state, event, false);
    table.completed.remove(&overlapped);
    table
        .result_waits
        .retain(|(_, address), _| *address != overlapped);
    let sequence = table.next_sequence;
    table.next_sequence = table.next_sequence.wrapping_add(1);
    table.pending.insert(
        overlapped,
        PendingIo {
            handle,
            owner_teb: teb,
            overlapped,
            event,
            completion,
            completion_reserved,
            completion_routine,
            operation,
            sequence,
        },
    );
    drop(table);
    state.hooks.signal();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn arm_pipe_read(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    endpoint: Arc<Endpoint>,
    buffer: u64,
    count: usize,
    overlapped: u64,
    completion_routine: u64,
) -> Result<(), u32> {
    if count != 0 && memory.check_write(buffer, count).is_err() {
        return Err(ERROR_NOACCESS);
    }
    arm_operation(
        state,
        teb,
        memory,
        handle,
        overlapped,
        completion_routine,
        PendingOperation::Read {
            endpoint,
            buffer,
            count,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn arm_pipe_write(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    endpoint: Arc<Endpoint>,
    buffer: u64,
    count: usize,
    overlapped: u64,
    completion_routine: u64,
) -> Result<(), u32> {
    let mut data = vec![0; count];
    if count != 0 && memory.read_bytes(buffer, &mut data).is_err() {
        return Err(ERROR_NOACCESS);
    }
    arm_operation(
        state,
        teb,
        memory,
        handle,
        overlapped,
        completion_routine,
        PendingOperation::Write { endpoint, data },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn arm_pipe_transact(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    endpoint: Arc<Endpoint>,
    in_buffer: u64,
    in_count: usize,
    out_buffer: u64,
    out_count: usize,
    overlapped: u64,
) -> Result<(), u32> {
    let mut data = vec![0; in_count];
    if in_count != 0 && memory.read_bytes(in_buffer, &mut data).is_err() {
        return Err(ERROR_NOACCESS);
    }
    if out_count != 0 && memory.check_write(out_buffer, out_count).is_err() {
        return Err(ERROR_NOACCESS);
    }
    arm_operation(
        state,
        teb,
        memory,
        handle,
        overlapped,
        0,
        PendingOperation::Transact {
            endpoint,
            data,
            buffer: out_buffer,
            count: out_count,
            written: false,
        },
    )
}

pub(super) fn arm_pipe_connect(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    endpoint: Arc<Endpoint>,
    overlapped: u64,
) -> Result<(), u32> {
    arm_operation(
        state,
        teb,
        memory,
        handle,
        overlapped,
        0,
        PendingOperation::Connect { endpoint },
    )
}

fn complete_operation(
    state: &ServicesState,
    table: &mut AsyncIoState,
    memory: &mut GuestMemory,
    operation: PendingIo,
    status: u32,
    bytes: u32,
) {
    let internal = if status == ERROR_OPERATION_ABORTED {
        0xC000_0120
    } else {
        u64::from(status)
    };
    let _ = memory.write_u64(operation.overlapped, internal);
    let _ = memory.write_u64(operation.overlapped + 8, u64::from(bytes));
    if operation.completion_routine == 0 {
        signal_overlapped_event(state, operation.event, true);
        if let Some(completion) = operation.completion.as_ref()
            && operation.event & 1 == 0
        {
            if operation.completion_reserved {
                let _ = super::iocp::queue_reserved_socket_completion(
                    state,
                    &completion.port,
                    bytes,
                    completion.key,
                    operation.overlapped,
                    status,
                );
            } else {
                let _ = super::iocp::queue_socket_completion(
                    state,
                    &completion.port,
                    bytes,
                    completion.key,
                    operation.overlapped,
                    status,
                );
            }
        }
    } else {
        let _ = super::apc::queue_io_completion(
            state,
            operation.owner_teb,
            operation.completion_routine,
            u64::from(status),
            u64::from(bytes),
            operation.overlapped,
            0,
        );
    }
    if operation.event & 1 == 0 {
        super::threadpool::queue_io_completion(
            state,
            operation.handle,
            operation.overlapped,
            status,
            bytes,
        );
    }
    if table.completed.len() == MAX_COMPLETED_IO
        && let Some(oldest) = table.completed.keys().next().copied()
    {
        table.completed.remove(&oldest);
    }
    table
        .result_waits
        .retain(|(_, address), _| *address != operation.overlapped);
    table.completed.insert(
        operation.overlapped,
        CompletedIo {
            handle: operation.handle,
            status,
            bytes,
        },
    );
    state.hooks.signal();
}

/// Complete every pipe operation whose peer state can make progress. Passing
/// over a still-blocked operation is deterministic because insertion sequence
/// order is retained and the table is bounded.
pub(crate) fn pump_pending(state: &ServicesState, memory: &mut GuestMemory) {
    let keys: Vec<u64> = {
        let table = state.async_io();
        let mut operations: Vec<(u64, u64)> = table
            .pending
            .iter()
            .map(|(key, operation)| (operation.sequence, *key))
            .collect();
        operations.sort_unstable();
        operations.into_iter().map(|(_, key)| key).collect()
    };
    for key in keys {
        let Some(mut operation) = state.async_io().pending.remove(&key) else {
            continue;
        };
        enum Attempt {
            Pending(PendingIo),
            Complete(PendingIo, u32, u32),
        }
        let attempt = match &mut operation.operation {
            PendingOperation::Connect { endpoint } => {
                if endpoint.connected() {
                    Attempt::Complete(operation, 0, 0)
                } else {
                    Attempt::Pending(operation)
                }
            }
            PendingOperation::Read {
                endpoint,
                buffer,
                count,
            } => match endpoint.read(*count, false) {
                Ok((bytes, _, left)) => {
                    let memory_error =
                        !bytes.is_empty() && memory.write_bytes(*buffer, &bytes).is_err();
                    if memory_error {
                        Attempt::Complete(operation, ERROR_NOACCESS, 0)
                    } else {
                        Attempt::Complete(
                            operation,
                            if left != 0 { ERROR_MORE_DATA } else { 0 },
                            bytes.len() as u32,
                        )
                    }
                }
                Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => Attempt::Pending(operation),
                Err(error) => Attempt::Complete(operation, error, 0),
            },
            PendingOperation::Transact {
                endpoint,
                data,
                buffer,
                count,
                written,
            } => {
                if !*written {
                    match endpoint.write(data) {
                        Ok(_) => {
                            *written = true;
                            Attempt::Pending(operation)
                        }
                        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => Attempt::Pending(operation),
                        Err(error) => Attempt::Complete(operation, error, 0),
                    }
                } else {
                    match endpoint.read(*count, false) {
                        Ok((bytes, _, left)) => {
                            let memory_error =
                                !bytes.is_empty() && memory.write_bytes(*buffer, &bytes).is_err();
                            if memory_error {
                                Attempt::Complete(operation, ERROR_NOACCESS, 0)
                            } else {
                                Attempt::Complete(
                                    operation,
                                    if left != 0 { ERROR_MORE_DATA } else { 0 },
                                    bytes.len() as u32,
                                )
                            }
                        }
                        Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => Attempt::Pending(operation),
                        Err(error) => Attempt::Complete(operation, error, 0),
                    }
                }
            }
            PendingOperation::Write { endpoint, data } => match endpoint.write(data) {
                Ok(bytes) => Attempt::Complete(operation, 0, bytes as u32),
                Err(ERROR_PIPE_BUSY | ERROR_NO_DATA) => Attempt::Pending(operation),
                Err(error) => Attempt::Complete(operation, error, 0),
            },
        };
        match attempt {
            Attempt::Pending(operation) => {
                state.async_io().pending.insert(key, operation);
            }
            Attempt::Complete(operation, status, bytes) => {
                let mut table = state.async_io();
                complete_operation(state, &mut table, memory, operation, status, bytes);
            }
        }
    }
}

/// Cancel matching pending operations and publish the documented aborted
/// completion for each one. The owner filter implements CancelIo's initiating
/// thread rule; None matches every thread for CancelIoEx.
pub(super) fn cancel(
    state: &ServicesState,
    memory: &mut GuestMemory,
    handle: u64,
    overlapped: Option<u64>,
    owner_teb: Option<u64>,
) -> u32 {
    let keys: Vec<u64> = state
        .async_io()
        .pending
        .iter()
        .filter_map(|(key, operation)| {
            (operation.handle == handle
                && overlapped.is_none_or(|wanted| wanted == operation.overlapped)
                && owner_teb.is_none_or(|owner| owner == operation.owner_teb))
            .then_some(*key)
        })
        .collect();
    let count = keys.len() as u32;
    for key in keys {
        let Some(operation) = state.async_io().pending.remove(&key) else {
            continue;
        };
        let mut table = state.async_io();
        complete_operation(
            state,
            &mut table,
            memory,
            operation,
            ERROR_OPERATION_ABORTED,
            0,
        );
    }
    count
}

/// Record that a thread is inside a synchronous file/pipe transfer which may
/// block. Cancellation is keyed by the initiating thread exactly as
/// CancelSynchronousIo specifies.
pub(super) fn note_sync_io_wait(state: &ServicesState, teb: u64) {
    state
        .async_io()
        .sync_io
        .entry(teb)
        .or_insert(SyncIoWait { cancelled: false });
}

pub(super) fn clear_sync_io_wait(state: &ServicesState, teb: u64) {
    state.async_io().sync_io.remove(&teb);
}

pub(super) fn sync_io_cancelled(state: &ServicesState, teb: u64) -> bool {
    state
        .async_io()
        .sync_io
        .get(&teb)
        .is_some_and(|wait| wait.cancelled)
}

/// Consume a cancellation already aimed at this thread's active synchronous
/// transfer. A non-cancelled marker remains in place for the next retry.
pub(super) fn take_sync_io_cancellation(state: &ServicesState, teb: u64) -> bool {
    let cancelled = state
        .async_io()
        .sync_io
        .get(&teb)
        .is_some_and(|wait| wait.cancelled);
    if cancelled {
        state.async_io().sync_io.remove(&teb);
    }
    cancelled
}

/// Cancel the synchronous transfer a live target thread is currently inside.
/// Unlike an overlapped operation there is no OVERLAPPED publication: the
/// initiating service itself must report ERROR_OPERATION_ABORTED when retried.
pub(super) fn cancel_sync_io(state: &ServicesState, teb: u64) -> bool {
    let mut table = state.async_io();
    let Some(wait) = table.sync_io.get_mut(&teb) else {
        return false;
    };
    wait.cancelled = true;
    drop(table);
    state.hooks.signal();
    true
}

/// `GetOverlappedResult` and its extended form. Timeout waits are retried by
/// the scheduler rather than by host blocking; the deadline belongs to one
/// continuous logical wait keyed by thread and overlapped token.
/// Cancel every pending operation initiated by one thread. Windows uses this
/// process-wide teardown rule when the initiating thread exits; notification
/// state is still published exactly as for an explicit cancellation.
pub(crate) fn cancel_thread(
    state: &ServicesState,
    memory: &mut GuestMemory,
    owner_teb: u64,
) -> u32 {
    let keys: Vec<u64> = state
        .async_io()
        .pending
        .iter()
        .filter_map(|(key, operation)| (operation.owner_teb == owner_teb).then_some(*key))
        .collect();
    let count = keys.len() as u32;
    for key in keys {
        let Some(operation) = state.async_io().pending.remove(&key) else {
            continue;
        };
        let mut table = state.async_io();
        complete_operation(
            state,
            &mut table,
            memory,
            operation,
            ERROR_OPERATION_ABORTED,
            0,
        );
    }
    count
}

#[allow(clippy::too_many_arguments)]
pub(super) fn get_overlapped_result(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    handle: u64,
    overlapped: u64,
    transferred_out: u64,
    timeout: u32,
    alertable: bool,
) -> Result<u64, ExitReason> {
    if overlapped == 0 || transferred_out == 0 || memory.check_write(transferred_out, 4).is_err() {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    if alertable && super::apc::finish_alertable(state, teb) {
        state.async_io().result_waits.remove(&(teb, overlapped));
        return state.fail(teb, super::apc::WAIT_IO_COMPLETION as u32, 0);
    }
    let (pending, completed) = {
        let table = state.async_io();
        (
            table
                .pending
                .get(&overlapped)
                .map(|operation| (operation.handle, operation.sequence)),
            table
                .completed
                .get(&overlapped)
                .map(|completion| (completion.handle, completion.status, completion.bytes)),
        )
    };
    if let Some((completed_handle, status, bytes)) = completed {
        if completed_handle != handle {
            return state.fail(teb, ERROR_INVALID_HANDLE, 0);
        }
        memory
            .write_u32(transferred_out, bytes)
            .map_err(ExitReason::MemoryFault)?;
        state.async_io().result_waits.remove(&(teb, overlapped));
        if alertable {
            super::apc::set_alertable(state, teb, false);
        }
        return if status == 0 {
            Ok(1)
        } else {
            state.fail(teb, status, 0)
        };
    }
    let Some((pending_handle, _)) = pending else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    if pending_handle != handle {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    if timeout == 0 {
        return state.fail(teb, ERROR_IO_INCOMPLETE, 0);
    }
    if !state.hooks.is_attached() {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    if alertable {
        super::apc::set_alertable(state, teb, true);
    }
    let deadline = {
        let mut table = state.async_io();
        *table
            .result_waits
            .entry((teb, overlapped))
            .or_insert_with(|| state.deadline(timeout))
    };
    if deadline.is_some_and(|deadline| state.clock.performance_count() >= deadline) {
        state.async_io().result_waits.remove(&(teb, overlapped));
        if alertable {
            super::apc::set_alertable(state, teb, false);
        }
        return state.fail(teb, ERROR_WAIT_TIMEOUT, 0);
    }
    Err(ExitReason::GuestBlocked)
}
