// SPDX-License-Identifier: GPL-3.0-or-later

//! FIFO asynchronous procedure calls owned by guest threads.
//!
//! User APCs run only while their target thread is in an alertable service.
//! Special user APCs may additionally be injected at the next scheduler-owned
//! instruction boundary. I/O completion APCs share the same bounded FIFO so
//! their relative order with user APCs is stable.

use super::{ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ServicesState};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStep, CallbackTask, ImportRegistry};
use crate::memory::GuestMemory;
use std::collections::VecDeque;
use std::sync::Arc;

pub(crate) const WAIT_IO_COMPLETION: u64 = 0xC0;
pub(crate) const QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC: u64 = 1;
const MAX_APCS_PER_THREAD: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApcKind {
    User,
    IoCompletion,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingApc {
    pub(crate) kind: ApcKind,
    pub(crate) special: bool,
    pub(crate) entry: u64,
    pub(crate) args: [u64; 4],
}

struct ApcTask {
    state: Arc<ServicesState>,
    teb: u64,
    alertable_wait: bool,
    calls: VecDeque<PendingApc>,
}

impl CallbackTask for ApcTask {
    fn abandon(&mut self, _memory: &mut GuestMemory) {
        let mut table = self.state.threads.lock().expect("guest thread table");
        if let Some(thread) = table
            .threads
            .values_mut()
            .find(|thread| thread.teb == self.teb)
        {
            thread.apc_running = false;
        }
    }

    fn resume(
        &mut self,
        _result: u64,
        _teb: u64,
        _memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(apc) = self.calls.pop_front() {
            return Ok(CallbackStep::Call {
                entry: apc.entry,
                args: apc.args,
            });
        }
        {
            let mut table = self.state.threads.lock().expect("guest thread table");
            if let Some(thread) = table
                .threads
                .values_mut()
                .find(|thread| thread.teb == self.teb)
            {
                thread.apc_running = false;
                if self.alertable_wait {
                    thread.apc_delivered = true;
                }
            }
        }
        self.state.hooks.signal();
        Ok(CallbackStep::Return(0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueApcError {
    InvalidParameter,
    InvalidHandle,
    Full,
}

fn queue_apc(
    state: &Arc<ServicesState>,
    teb: u64,
    thread_handle: u64,
    apc: PendingApc,
) -> Result<Result<(), QueueApcError>, ExitReason> {
    if apc.entry == 0 || (apc.special && apc.kind != ApcKind::User) {
        return Ok(Err(QueueApcError::InvalidParameter));
    }
    let (object, _access) = match state.thread_handle(teb, thread_handle) {
        Ok(found) => found,
        Err(_) => return Ok(Err(QueueApcError::InvalidHandle)),
    };
    let mut table = state.threads.lock().expect("guest thread table");
    for thread in table.threads.values_mut() {
        if std::sync::Arc::ptr_eq(&thread.object, &object) {
            if thread.apcs.len() >= MAX_APCS_PER_THREAD {
                return Ok(Err(QueueApcError::Full));
            }
            thread.apcs.push_back(apc);
            drop(table);
            state.hooks.signal();
            return Ok(Ok(()));
        }
    }
    Ok(Err(QueueApcError::InvalidHandle))
}

fn queue_failure<T>(
    state: &ServicesState,
    teb: u64,
    error: QueueApcError,
    value: T,
) -> Result<T, ExitReason> {
    state.fail(
        teb,
        match error {
            QueueApcError::InvalidParameter => ERROR_INVALID_PARAMETER,
            QueueApcError::InvalidHandle => super::ERROR_INVALID_HANDLE,
            QueueApcError::Full => ERROR_NOT_ENOUGH_MEMORY,
        },
        value,
    )
}

fn queue_user(
    state: &Arc<ServicesState>,
    teb: u64,
    callback: u64,
    thread: u64,
    data: u64,
    special: bool,
) -> Result<u64, ExitReason> {
    match queue_apc(
        state,
        teb,
        thread,
        PendingApc {
            kind: ApcKind::User,
            special,
            entry: callback,
            args: [data, 0, 0, 0],
        },
    )? {
        Ok(()) => Ok(1),
        Err(error) => queue_failure(state, teb, error, 0),
    }
}

/// `QueueUserAPC`: queue one ordinary user APC for the target thread.
pub(crate) fn queue_user_apc_typed(
    state: &Arc<ServicesState>,
    teb: u64,
    callback: u64,
    thread: u64,
    data: u64,
) -> Result<u64, ExitReason> {
    queue_user(state, teb, callback, thread, data, false)
}

/// `QueueUserAPC2`: flag zero is the ordinary user-APC form; the documented
/// special-user flag is preserved so the scheduler may inject it at the next
/// safe guest-instruction boundary even outside an alertable wait.
pub(crate) fn queue_user_apc2_typed(
    state: &Arc<ServicesState>,
    teb: u64,
    callback: u64,
    thread: u64,
    data: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if flags & !QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let queued = queue_user(
        state,
        teb,
        callback,
        thread,
        data,
        flags & QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC != 0,
    )?;
    if queued != 0 && flags & QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC != 0 {
        state.hooks.yield_turn();
    }
    Ok(queued)
}

/// `NtQueueApcThread` uses the NT triple-argument user-APC ABI. Xenora keeps
/// the APC kind explicit so future system-special APCs do not erase that
/// distinction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nt_queue_apc_thread_typed(
    state: &Arc<ServicesState>,
    teb: u64,
    thread: u64,
    callback: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
) -> Result<u64, ExitReason> {
    match queue_apc(
        state,
        teb,
        thread,
        PendingApc {
            kind: ApcKind::User,
            special: false,
            entry: callback,
            args: [arg1, arg2, arg3, 0],
        },
    )? {
        Ok(()) => Ok(0),
        Err(QueueApcError::InvalidParameter) => Ok(0xC000_000D),
        Err(QueueApcError::InvalidHandle) => Ok(0xC000_0008),
        Err(QueueApcError::Full) => Ok(0xC000_009A),
    }
}

/// Queue the completion routine of one overlapped I/O operation. Completion
/// routines receive `(error, bytes, overlapped)` and run only at alertable
/// points, never through the special preemption path.
pub(crate) fn queue_io_completion(
    state: &ServicesState,
    target_teb: u64,
    routine: u64,
    error: u64,
    bytes: u64,
    overlapped: u64,
    tail: u64,
) -> bool {
    if routine == 0 {
        return false;
    }
    let queued = {
        let mut table = state.threads.lock().expect("guest thread table");
        let Some(thread) = table
            .threads
            .values_mut()
            .find(|thread| thread.teb == target_teb)
        else {
            return false;
        };
        if thread.apcs.len() >= MAX_APCS_PER_THREAD {
            false
        } else {
            thread.apcs.push_back(PendingApc {
                kind: ApcKind::IoCompletion,
                special: false,
                entry: routine,
                args: [error, bytes, overlapped, tail],
            });
            true
        }
    };
    if queued {
        state.hooks.signal();
    }
    queued
}

/// Whether one more I/O-completion APC can be queued for the thread. This is
/// a submission-time preflight only; insertion remains atomic in the queueing
/// function itself.
pub(crate) fn can_queue_io_completion(state: &ServicesState, target_teb: u64) -> bool {
    let table = state.threads.lock().expect("guest thread table");
    table
        .threads
        .values()
        .find(|thread| thread.teb == target_teb)
        .is_some_and(|thread| thread.apcs.len() < MAX_APCS_PER_THREAD)
}

/// Whether this thread has any queued APC. Wait services use this to enter an
/// alertable retry even when their timeout is zero.
pub(crate) fn has_pending(state: &ServicesState, teb: u64) -> bool {
    let table = state.threads.lock().expect("guest thread table");
    table
        .threads
        .values()
        .find(|thread| thread.teb == teb)
        .is_some_and(|thread| !thread.apcs.is_empty())
}

/// Consume the delivery marker an APC task left for the alertable wait that
/// triggered it.
pub(crate) fn take_delivered(state: &ServicesState, teb: u64) -> bool {
    let mut table = state.threads.lock().expect("guest thread table");
    let Some(thread) = table.threads.values_mut().find(|thread| thread.teb == teb) else {
        return false;
    };
    std::mem::take(&mut thread.apc_delivered)
}

pub(crate) fn set_alertable(state: &ServicesState, teb: u64, alertable: bool) {
    let mut table = state.threads.lock().expect("guest thread table");
    if let Some(thread) = table.threads.values_mut().find(|thread| thread.teb == teb) {
        thread.apc_alertable = alertable;
    }
}

/// Finish an alertable service. A delivered APC consumes the service's wait
/// registration and reports the shared Win32/Winsock completion code; any
/// other outcome merely leaves the alertable state.
pub(crate) fn finish_alertable(state: &ServicesState, teb: u64) -> bool {
    if !take_delivered(state, teb) {
        return false;
    }
    state.clear_sleep_wait(teb);
    set_alertable(state, teb, false);
    true
}

/// Pop the currently deliverable FIFO prefix for `teb`. Ordinary APCs are
/// deliverable only while the thread is in an alertable service boundary;
/// special user APCs are deliverable at every scheduler boundary. A leading
/// ordinary APC preserves FIFO order by blocking later entries.
fn pop_deliverable(state: &Arc<ServicesState>, teb: u64) -> Option<(VecDeque<PendingApc>, bool)> {
    let mut table = state.threads.lock().expect("guest thread table");
    let thread = table
        .threads
        .values_mut()
        .find(|thread| thread.teb == teb)?;
    if thread.apc_running {
        return None;
    }
    let alertable = thread.apc_alertable;
    let mut calls = VecDeque::new();
    while let Some(apc) = thread.apcs.front().copied() {
        if !alertable && !apc.special {
            break;
        }
        thread.apcs.pop_front();
        calls.push_back(apc);
    }
    if calls.is_empty() {
        None
    } else {
        thread.apc_running = true;
        Some((calls, alertable))
    }
}

/// Inject all currently deliverable APCs on the thread whose execution is at
/// a scheduler boundary. The injected callback frame restores the complete
/// interrupted context when the last routine returns.
pub(crate) fn inject_ready(
    state: &Arc<ServicesState>,
    registry: &ImportRegistry,
    cpu: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> Result<bool, ExitReason> {
    let Some((mut calls, alertable_wait)) = pop_deliverable(state, cpu.gs_base) else {
        return Ok(false);
    };
    let Some(first) = calls.pop_front() else {
        return Ok(false);
    };
    registry.inject_task_callback(
        cpu,
        memory,
        Box::new(ApcTask {
            state: Arc::clone(state),
            teb: cpu.gs_base,
            alertable_wait,
            calls,
        }),
        first.entry,
        first.args,
    )?;
    Ok(true)
}

/// `NtTestAlert`: when APCs are pending, enter a scheduler retry that lets the
/// injection path execute them before this service returns success.
pub(crate) fn nt_test_alert_typed(state: &Arc<ServicesState>, teb: u64) -> Result<u64, ExitReason> {
    if take_delivered(state, teb) || !has_pending(state, teb) {
        state.clear_sleep_wait(teb);
        set_alertable(state, teb, false);
        return Ok(0);
    }
    set_alertable(state, teb, true);
    state.arm_immediate_sleep_wait(teb);
    Err(ExitReason::GuestBlocked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuState;
    use crate::services::MockClock;
    use crate::services::threads::ThreadRequest;

    const MAIN_TEB: u64 = 0x70000;

    fn attached() -> (Arc<ServicesState>, GuestMemory) {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut cpu = CpuState::new(0, 0);
        cpu.gs_base = MAIN_TEB;
        let memory = GuestMemory::default();
        state.attach_scheduler(&cpu, &memory).unwrap();
        (state, memory)
    }

    fn worker(state: &Arc<ServicesState>, memory: &mut GuestMemory) -> u64 {
        state
            .create_thread(
                MAIN_TEB,
                memory,
                &ThreadRequest {
                    stack: 0,
                    start: 0x1000,
                    parameter: 0,
                    suspended: false,
                    reservation: false,
                    id_output: 0,
                },
            )
            .unwrap()
    }

    #[test]
    fn queue_user_apc_preserves_fifo_order_and_bounds_the_thread_queue() {
        let (state, mut memory) = attached();
        let thread = worker(&state, &mut memory);
        for index in 0..MAX_APCS_PER_THREAD {
            assert_eq!(
                queue_user_apc_typed(&state, MAIN_TEB, 0x2000, thread, index as u64).unwrap(),
                1
            );
        }
        assert_eq!(
            queue_user_apc_typed(&state, MAIN_TEB, 0x2000, thread, 0xFFFF).unwrap(),
            0
        );
        assert_eq!(state.last_error(MAIN_TEB), ERROR_NOT_ENOUGH_MEMORY);
        let table = state.threads.lock().unwrap();
        let values: Vec<u64> = table
            .threads
            .values()
            .find(|guest| guest.teb != MAIN_TEB)
            .unwrap()
            .apcs
            .iter()
            .map(|apc| apc.args[0])
            .collect();
        assert_eq!(values, (0..MAX_APCS_PER_THREAD as u64).collect::<Vec<_>>());
    }

    #[test]
    fn queue_user_apc2_rejects_unknown_flags_and_marks_the_special_form() {
        let (state, mut memory) = attached();
        let thread = worker(&state, &mut memory);
        assert_eq!(
            queue_user_apc2_typed(&state, MAIN_TEB, 0x2000, thread, 1, 2).unwrap(),
            0
        );
        assert_eq!(state.last_error(MAIN_TEB), ERROR_INVALID_PARAMETER);
        assert_eq!(
            queue_user_apc2_typed(
                &state,
                MAIN_TEB,
                0x2000,
                thread,
                1,
                QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC,
            )
            .unwrap(),
            1
        );
        let table = state.threads.lock().unwrap();
        assert!(
            table
                .threads
                .values()
                .find(|guest| guest.teb != MAIN_TEB)
                .unwrap()
                .apcs
                .front()
                .unwrap()
                .special
        );
    }
}
