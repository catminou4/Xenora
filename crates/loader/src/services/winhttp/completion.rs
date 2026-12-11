// SPDX-License-Identifier: GPL-3.0-or-later

//! Status notifications and asynchronous completions for WinHTTP handles.
//!
//! Xenora has no WinHTTP worker threads. A call on an asynchronous handle does
//! its bounded loopback work on the calling guest thread and then delivers the
//! completion through the status callback before it returns. A call made from
//! inside such a callback queues its completion instead; it is delivered after
//! that callback returns, so a callback-driven read loop does not recurse.
//!
//! The status information follows the Microsoft Learn pages for
//! `WINHTTP_STATUS_CALLBACK`, `WINHTTP_ASYNC_RESULT`,
//! `WINHTTP_WEB_SOCKET_STATUS` and `WINHTTP_WEB_SOCKET_ASYNC_RESULT`.
//! Numeric values come from the public mingw-w64 `winhttp.h`.

use super::{
    HANDLE_NOTIFICATION_FLAGS, ServicesState, WinHttpHandle, WinHttpHandles, memory_fault,
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Weak};

const HEADERS_AVAILABLE: u32 = 0x0002_0000;
const DATA_AVAILABLE: u32 = 0x0004_0000;
const READ_COMPLETE: u32 = 0x0008_0000;
const WRITE_COMPLETE: u32 = 0x0010_0000;
pub(super) const REQUEST_ERROR: u32 = 0x0020_0000;
const SENDREQUEST_COMPLETE: u32 = 0x0040_0000;
const GETPROXYFORURL_COMPLETE: u32 = 0x0100_0000;
const CLOSE_COMPLETE: u32 = 0x0200_0000;
const SHUTDOWN_COMPLETE: u32 = 0x0400_0000;

/// `WINHTTP_CALLBACK_FLAG_ALL_COMPLETIONS` and the two WebSocket completions,
/// which that mask does not include.
const COMPLETION_FLAGS: u32 = HEADERS_AVAILABLE
    | DATA_AVAILABLE
    | READ_COMPLETE
    | WRITE_COMPLETE
    | REQUEST_ERROR
    | SENDREQUEST_COMPLETE
    | GETPROXYFORURL_COMPLETE
    | CLOSE_COMPLETE
    | SHUTDOWN_COMPLETE;
const SECURE_FAILURE: u32 = super::tls::SECURE_FAILURE_STATUS;
const ALL_NOTIFICATIONS: u32 = u32::MAX;

const ERROR_WINHTTP_OPERATION_CANCELLED: u32 = 12017;

/// Whether `WinHttpSetStatusCallback` accepts a notification mask. Progress
/// notifications that Xenora never raises, such as name resolution or
/// redirects, are accepted only as part of `ALL_NOTIFICATIONS`.
pub(super) fn supported_mask(flags: u32) -> bool {
    flags == ALL_NOTIFICATIONS
        || flags & !(HANDLE_NOTIFICATION_FLAGS | COMPLETION_FLAGS | SECURE_FAILURE) == 0
}

/// A call that completes through the status callback on asynchronous handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    SendRequest,
    WriteData,
    ReceiveResponse,
    QueryDataAvailable,
    ReadData,
    SocketSend,
    SocketReceive,
    SocketShutdown,
    SocketClose,
}

impl Operation {
    fn success_status(self) -> u32 {
        match self {
            Self::SendRequest => SENDREQUEST_COMPLETE,
            Self::WriteData | Self::SocketSend => WRITE_COMPLETE,
            Self::ReceiveResponse => HEADERS_AVAILABLE,
            Self::QueryDataAvailable => DATA_AVAILABLE,
            Self::ReadData | Self::SocketReceive => READ_COMPLETE,
            Self::SocketShutdown => SHUTDOWN_COMPLETE,
            Self::SocketClose => CLOSE_COMPLETE,
        }
    }

    /// `WINHTTP_ASYNC_RESULT.dwResult`. The public identifiers name only the
    /// HTTP calls. For WebSocket calls Xenora reports the identifier of the
    /// transfer direction; the value Windows uses there is not documented.
    fn api(self) -> u64 {
        match self {
            Self::ReceiveResponse => 1,
            Self::QueryDataAvailable => 2,
            Self::ReadData | Self::SocketReceive => 3,
            Self::WriteData | Self::SocketSend | Self::SocketShutdown | Self::SocketClose => 4,
            Self::SendRequest => 5,
        }
    }

    /// `WINHTTP_WEB_SOCKET_OPERATION`, for the calls on a WebSocket handle.
    fn socket_operation(self) -> Option<u32> {
        match self {
            Self::SocketSend => Some(0),
            Self::SocketReceive => Some(1),
            Self::SocketClose => Some(2),
            Self::SocketShutdown => Some(3),
            _ => None,
        }
    }

    /// Whether a new `self` is refused while `queued` has not been delivered.
    /// An HTTP request runs one operation at a time. A WebSocket allows one
    /// operation per direction, and a pending close blocks both directions.
    fn waits_for(self, queued: Self) -> bool {
        use Operation::{SocketClose, SocketReceive, SocketSend, SocketShutdown};
        match self {
            SocketSend | SocketShutdown | SocketClose => {
                matches!(queued, SocketSend | SocketShutdown | SocketClose)
            }
            SocketReceive => matches!(queued, SocketReceive | SocketClose),
            _ => true,
        }
    }
}

/// What a successful operation reports beside its status.
#[derive(Clone, Copy)]
pub(super) enum Success {
    /// `lpvStatusInformation` is NULL.
    Empty,
    /// A buffer the guest already owns, with the byte count as the length.
    Guest { address: u64, length: u32 },
    /// A DWORD that WinHTTP owns while the callback runs.
    Dword(u32),
    /// `WINHTTP_WEB_SOCKET_STATUS`.
    SocketStatus { bytes: u32, kind: u32 },
}

#[derive(Clone, Copy)]
pub(super) struct Completion {
    pub(super) handle: u64,
    pub(super) operation: Operation,
    pub(super) result: Result<Success, u32>,
    pub(super) secure_failure: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) enum Information {
    Success(Success),
    /// An `HINTERNET`, for the handle lifecycle notifications.
    Handle(u64),
    /// `WINHTTP_ASYNC_RESULT`, extended with the operation on a WebSocket.
    Failure {
        operation: Operation,
        error: u32,
    },
}

/// One status callback invocation, resolved against a handle.
#[derive(Clone, Copy)]
pub(super) struct Notice {
    entry: u64,
    handle: u64,
    context: u64,
    status: u32,
    information: Information,
}

impl Notice {
    /// Lays out the status information and returns the Win64 register
    /// arguments, plus any heap block that must live until the callback
    /// returns. `scratch` is the service's 16 bytes at callback RSP+40: the
    /// first eight hold the fifth argument and the rest hold values that fit.
    fn arguments(
        &self,
        scratch: u64,
        memory: &mut GuestMemory,
    ) -> Result<([u64; 4], Option<u64>), ExitReason> {
        let inline = scratch + 8;
        let (pointer, length, block) = match self.information {
            Information::Success(Success::Empty) => (0, 0, None),
            Information::Success(Success::Guest { address, length }) => (address, length, None),
            Information::Success(Success::Dword(value)) => {
                memory
                    .write_u64(inline, u64::from(value))
                    .map_err(memory_fault)?;
                (inline, 4, None)
            }
            Information::Success(Success::SocketStatus { bytes, kind }) => {
                memory.write_u32(inline, bytes).map_err(memory_fault)?;
                memory.write_u32(inline + 4, kind).map_err(memory_fault)?;
                (inline, 8, None)
            }
            Information::Handle(handle) => {
                memory.write_u64(inline, handle).map_err(memory_fault)?;
                (inline, 8, None)
            }
            Information::Failure { operation, error } => {
                // DWORD_PTR dwResult, DWORD dwError and tail padding, then
                // WINHTTP_WEB_SOCKET_OPERATION and its padding.
                let socket = operation.socket_operation();
                let length = if socket.is_some() { 24 } else { 16 };
                let block = memory
                    .map_heap_allocation(PROCESS_HEAP, length)
                    .map_err(memory_fault)?;
                let mut bytes = vec![0; length];
                bytes[..8].copy_from_slice(&operation.api().to_le_bytes());
                bytes[8..12].copy_from_slice(&error.to_le_bytes());
                if let Some(socket) = socket {
                    bytes[16..20].copy_from_slice(&socket.to_le_bytes());
                }
                memory.write_bytes(block, &bytes).map_err(memory_fault)?;
                (block, length as u32, Some(block))
            }
        };
        memory
            .write_u64(scratch, u64::from(length))
            .map_err(memory_fault)?;
        Ok((
            [self.handle, self.context, u64::from(self.status), pointer],
            block,
        ))
    }
}

impl WinHttpHandle {
    /// The notification this handle's callback asked for, if any.
    pub(super) fn notice(
        &self,
        handle: u64,
        status: u32,
        information: Information,
    ) -> Option<Notice> {
        let callback = self
            .callback
            .filter(|callback| callback.flags & status != 0)?;
        Some(Notice {
            entry: callback.entry,
            handle,
            context: self.context,
            status,
            information,
        })
    }

    fn secure_failure_notice(&self, completion: Completion) -> Option<Notice> {
        self.notice(
            completion.handle,
            SECURE_FAILURE,
            Information::Success(Success::Dword(completion.secure_failure?)),
        )
    }

    pub(super) fn completion_notice(&self, completion: Completion) -> Option<Notice> {
        let (status, information) = match completion.result {
            Ok(success) => (
                completion.operation.success_status(),
                Information::Success(success),
            ),
            Err(error) => (
                REQUEST_ERROR,
                Information::Failure {
                    operation: completion.operation,
                    error,
                },
            ),
        };
        self.notice(completion.handle, status, information)
    }

    /// The notification for a completion that closing this handle abandons.
    pub(super) fn cancelled_notice(&self, completion: Completion) -> Option<Notice> {
        self.completion_notice(Completion {
            result: Err(completion
                .result
                .err()
                .unwrap_or(ERROR_WINHTTP_OPERATION_CANCELLED)),
            ..completion
        })
    }
}

struct Pump {
    /// Dead once the delivering task is dropped, including when an exception
    /// or a thread exit discards its callback frame.
    alive: Weak<()>,
    queued: VecDeque<Completion>,
}

/// Completions waiting for the completion callback that issued them, by TEB.
#[derive(Default)]
pub(super) struct Pumps(BTreeMap<u64, Pump>);

impl Pumps {
    fn active(&mut self, teb: u64) -> Option<&mut VecDeque<Completion>> {
        if self
            .0
            .get(&teb)
            .is_some_and(|pump| pump.alive.strong_count() == 0)
        {
            self.0.remove(&teb);
        }
        self.0.get_mut(&teb).map(|pump| &mut pump.queued)
    }

    fn start(&mut self, teb: u64) -> Arc<()> {
        let token = Arc::new(());
        self.0.insert(
            teb,
            Pump {
                alive: Arc::downgrade(&token),
                queued: VecDeque::new(),
            },
        );
        token
    }

    /// Whether `operation` on `handle` must wait for an undelivered completion.
    pub(super) fn blocks(&self, handle: u64, operation: Operation) -> bool {
        self.0
            .values()
            .filter(|pump| pump.alive.strong_count() != 0)
            .flat_map(|pump| &pump.queued)
            .any(|queued| queued.handle == handle && operation.waits_for(queued.operation))
    }

    /// Removes every undelivered completion of a handle that is closing.
    pub(super) fn take(&mut self, handle: u64) -> Vec<Completion> {
        let mut taken = Vec::new();
        self.0.retain(|_, pump| pump.alive.strong_count() != 0);
        for pump in self.0.values_mut() {
            pump.queued.retain(|completion| {
                let closing = completion.handle == handle;
                if closing {
                    taken.push(*completion);
                }
                !closing
            });
        }
        taken
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

enum Source {
    /// Notifications fixed when the service was called.
    Ready(VecDeque<Notice>),
    /// Completions issued by this thread's completion callbacks. The token
    /// keeps the thread's queue alive for as long as this task exists.
    Thread { _token: Arc<()> },
}

struct Delivery {
    state: Arc<ServicesState>,
    teb: u64,
    value: u64,
    scratch: u64,
    block: Option<u64>,
    source: Source,
}

impl Delivery {
    fn next(&mut self) -> Option<Notice> {
        match &mut self.source {
            Source::Ready(notices) => notices.pop_front(),
            Source::Thread { .. } => {
                let mut handles = self.state.winhttp.lock().expect("WinHTTP handle table");
                handles.next_completion(self.teb)
            }
        }
    }
}

impl WinHttpHandles {
    fn resolve_completion(&mut self, teb: u64, completion: Completion) -> Option<Notice> {
        let entry = self.handles.get(&completion.handle)?;
        if let Some(notice) = entry.secure_failure_notice(completion) {
            // The operation's ordinary REQUEST_ERROR follows SECURE_FAILURE.
            // Resolve its callback again when it is delivered.
            if entry.completion_notice(completion).is_some() {
                self.pumps
                    .active(teb)
                    .expect("completion pump")
                    .push_front(Completion {
                        secure_failure: None,
                        ..completion
                    });
            }
            Some(notice)
        } else {
            entry.completion_notice(completion)
        }
    }

    fn next_completion(&mut self, teb: u64) -> Option<Notice> {
        while let Some(completion) = self.pumps.active(teb).and_then(VecDeque::pop_front) {
            // The mask, callback and context in force at delivery apply.
            if let Some(notice) = self.resolve_completion(teb, completion) {
                return Some(notice);
            }
        }
        self.pumps.0.remove(&teb);
        None
    }
}

impl CallbackTask for Delivery {
    fn resume(
        &mut self,
        _callback_result: u64,
        _teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(block) = self.block.take() {
            memory.release_heap_allocation(PROCESS_HEAP, block);
        }
        let Some(notice) = self.next() else {
            return Ok(CallbackStep::Return(self.value));
        };
        let (args, block) = notice.arguments(self.scratch, memory)?;
        self.block = block;
        Ok(CallbackStep::Call {
            entry: notice.entry,
            args,
        })
    }
}

fn begin(
    mut delivery: Delivery,
    first: Notice,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let (args, block) = first.arguments(delivery.scratch, memory)?;
    delivery.block = block;
    Ok(CallbackStart::Call {
        task: Box::new(delivery),
        entry: first.entry,
        args,
    })
}

/// Delivers `notices` in order, then returns `value` from the service.
pub(super) fn notify(
    state: &Arc<ServicesState>,
    teb: u64,
    notices: impl IntoIterator<Item = Notice>,
    value: u64,
    memory: &mut GuestMemory,
    scratch: u64,
) -> Result<CallbackStart, ExitReason> {
    let mut notices: VecDeque<_> = notices.into_iter().collect();
    let Some(first) = notices.pop_front() else {
        return Ok(CallbackStart::Return(value));
    };
    let delivery = Delivery {
        state: Arc::clone(state),
        teb,
        value,
        scratch,
        block: None,
        source: Source::Ready(notices),
    };
    begin(delivery, first, memory)
}

/// Delivers an asynchronous completion, or queues it behind the completion
/// callback that issued the call. The caller receives `value` either way.
pub(super) fn complete(
    state: &Arc<ServicesState>,
    teb: u64,
    completion: Completion,
    value: u64,
    memory: &mut GuestMemory,
    scratch: u64,
) -> Result<CallbackStart, ExitReason> {
    let (token, first) = {
        let mut handles = state.winhttp.lock().expect("WinHTTP handle table");
        if let Some(queue) = handles.pumps.active(teb) {
            queue.push_back(completion);
            return Ok(CallbackStart::Return(value));
        }
        let token = handles.pumps.start(teb);
        let Some(first) = handles.resolve_completion(teb, completion) else {
            handles.pumps.0.remove(&teb);
            return Ok(CallbackStart::Return(value));
        };
        (token, first)
    };
    let delivery = Delivery {
        state: Arc::clone(state),
        teb,
        value,
        scratch,
        block: None,
        source: Source::Thread { _token: token },
    };
    begin(delivery, first, memory)
}
