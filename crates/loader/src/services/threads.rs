// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest thread table and the thread services.
//!
//! A guest thread is a CPU context, a guarded stack and a TEB. It is not a host
//! thread: [`crate::scheduler`] runs one guest thread at a time on one host
//! thread. Without an attached scheduler `CreateThread` reports
//! `ERROR_NOT_SUPPORTED`, no thread object exists, and waits behave as they do
//! for a single thread.

use super::events::{INFINITE, SYNCHRONIZE, TICKS_PER_MILLI, Waitable};
use super::{
    CURRENT_THREAD, ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
    ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, GuestObject, KERNEL32, PAGE_SIZE,
    PROCESS_THREADS_V1, ServicesState, THREAD_QUERY_RIGHTS, THREAD_SET_RIGHTS,
};
use crate::cpu::{CpuState, ExitReason, Register};
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus};
use crate::memory::{ALLOCATION_GRANULARITY, GuestMemory, MemoryError, MemoryPermissions};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Most guest threads alive at once, the main thread included.
pub const MAX_THREADS: usize = 64;
pub(crate) type ParallelPlacement = (u64, Option<usize>);
pub(crate) type ParallelPlacementEntry = (u32, Option<ParallelPlacement>);
pub(crate) type ParallelReadyPlacement = (u32, Option<ParallelPlacement>, u64);

/// Stack of a thread created with a zero size.
pub const DEFAULT_STACK: u64 = 256 * 1024;
const MAX_STACK: u64 = 8 * 1024 * 1024;
/// Highest suspend count (MAXIMUM_SUSPEND_COUNT).
const MAX_SUSPEND: u32 = 127;
/// GetExitCodeThread result while the thread runs.
const STILL_ACTIVE: u32 = 259;
pub(super) const CREATE_SUSPENDED: u32 = 4;
pub(super) const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x0001_0000;
pub(super) const THREAD_ALL_ACCESS: u32 = 0x001F_FFFF;
const THREAD_TERMINATE: u32 = 1;
const THREAD_SUSPEND_RESUME: u32 = 2;
/// Rights that exist only on worker thread objects.
pub(super) const WORKER_RIGHTS: u32 = THREAD_TERMINATE | THREAD_SUSPEND_RESUME;
const ERROR_SIGNAL_REFUSED: u32 = 156;
const THREAD_SET_INFORMATION: u32 = 0x20;
/// Size of GROUP_AFFINITY: a KAFFINITY mask, a WORD group, three reserved WORDs.
const GROUP_AFFINITY_SIZE: usize = 16;

/// Each thread slot holds a guard page, the stack, a guard page and the TEB.
const THREAD_AREA: u64 = 0x0000_0006_0000_0000;
const THREAD_STRIDE: u64 = 0x0100_0000;
const TEB_OFFSET: u64 = 0x00F0_0000;
const TEB_SIZE: u64 = 0x2000;
const TEB_STACK_BASE: u64 = 0x08;
const TEB_STACK_LIMIT: u64 = 0x10;
const TEB_SELF: u64 = 0x30;

/// Return address of a thread's start routine. It is on the reserved
/// sentinel page, so the import dispatcher stops there before any fetch: a
/// start routine's return is a host event, never a guest fault.
pub(crate) const THREAD_RETURN: u64 =
    crate::tls::TLS_CALLBACK_RETURN - crate::imports::IMPORT_TRAMPOLINE_STRIDE;
const _: () = assert!(THREAD_RETURN & !0xFFF == crate::imports::RETURN_SENTINEL_PAGE);

/// Tail-call the actual ExitThread service with the worker's original return
/// slot and home area. The worker can use FLS without importing ExitThread.
pub(crate) fn prepare_worker_exit(
    registry: Option<&ImportRegistry>,
    cpu: &mut CpuState,
    memory: &mut GuestMemory,
    code: u32,
) -> Result<(), ExitReason> {
    let (registry, index) = registry
        .and_then(|registry| {
            registry
                .service_index(KERNEL32, "ExitThread")
                .map(|index| (registry, index))
        })
        .ok_or(ExitReason::ServiceAbiViolation)?;
    let rsp = cpu
        .get(Register::Rsp)
        .checked_sub(8)
        .ok_or(ExitReason::MemoryFault(MemoryError::Overflow))?;
    memory
        .write_u64(rsp, THREAD_RETURN)
        .map_err(ExitReason::MemoryFault)?;
    cpu.set(Register::Rsp, rsp);
    cpu.set(Register::Rcx, u64::from(code));
    cpu.rip = registry.dynamic_trampolines().expose(index);
    Ok(())
}

/// How a service asked the scheduler to act after it completed.
const SWITCH_NONE: u8 = 0;
const SWITCH_SIGNAL: u8 = 1;
const SWITCH_YIELD: u8 = 2;

/// Shared between the services, the import dispatcher and the scheduler.
#[derive(Default)]
pub(crate) struct SchedulerHooks {
    attached: AtomicBool,
    switch: AtomicU8,
    /// Monotonic count of service-side signal/yield notifications. Unlike the
    /// cooperative switch latch, parallel workers only observe this and never
    /// consume another worker's notification.
    wake_generation: AtomicU64,
}

impl SchedulerHooks {
    pub(crate) fn is_attached(&self) -> bool {
        self.attached.load(Ordering::SeqCst)
    }

    /// An object other threads may wait for changed.
    pub(super) fn signal(&self) {
        if self.is_attached() {
            self.wake_generation.fetch_add(1, Ordering::SeqCst);
            self.switch.fetch_max(SWITCH_SIGNAL, Ordering::SeqCst);
        }
    }

    pub(crate) fn yield_turn(&self) {
        self.wake_generation.fetch_add(1, Ordering::SeqCst);
        self.switch.store(SWITCH_YIELD, Ordering::SeqCst);
    }

    pub(crate) fn wake_generation(&self) -> u64 {
        self.wake_generation.load(Ordering::SeqCst)
    }

    /// Whether the dispatcher should stop the current thread after the call.
    pub(crate) fn switch_requested(&self) -> bool {
        self.switch.load(Ordering::SeqCst) != SWITCH_NONE
    }

    /// Take the request; true if the thread gives up its turn.
    pub(crate) fn take_switch(&self) -> bool {
        self.switch.swap(SWITCH_NONE, Ordering::SeqCst) == SWITCH_YIELD
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunState {
    Ready,
    /// Waiting in a service; the sequence number orders waiters.
    Blocked(u64),
}

pub(crate) struct GuestThread {
    pub(super) teb: u64,
    pub(super) start_address: u64,
    static_tls_array: Option<u64>,
    /// Taken by the scheduler while the thread runs.
    pub(crate) cpu: Option<CpuState>,
    pub(crate) run: RunState,
    pub(crate) suspend: u32,
    /// Explicit group-zero affinity, or zero when the thread inherits the
    /// current process affinity. A nonzero value is always a subset of it.
    pub(crate) affinity: u64,
    /// Preferred logical processor in group zero. This is a scheduling hint,
    /// never a restriction, and defaults to processor zero.
    pub(crate) ideal_processor: u32,
    /// Logical parallel worker on which the current or most recent slice ran.
    pub(crate) current_processor: u32,
    /// What is left of a turn the thread interrupted by signaling.
    pub(crate) credit: Option<usize>,
    pub(super) object: Arc<Mutex<Waitable>>,
    slot: Option<u64>,
    allocations: Vec<u64>,
    /// Set by ExitThread and TerminateThread.
    pub(crate) exit: Option<u32>,
    pub(crate) clean_exit: bool,
    pub(crate) attach_cutoff: Option<u64>,
    pub(crate) notification: Option<ThreadNotification>,
    pub(crate) apcs: VecDeque<super::apc::PendingApc>,
    pub(crate) apc_alertable: bool,
    pub(crate) apc_delivered: bool,
    pub(crate) apc_running: bool,
    fls_cleanup_started: bool,
}

/// A DLL callback sequence running in the actual guest thread.
pub(crate) struct ThreadNotification {
    pub(crate) calls: VecDeque<crate::module_runtime::InitializerCall>,
    pub(crate) saved: CpuState,
    pub(crate) exit: Option<u32>,
    stack: u64,
}

impl ThreadNotification {
    pub(crate) fn new(
        cpu: &CpuState,
        calls: VecDeque<crate::module_runtime::InitializerCall>,
        exit: Option<u32>,
    ) -> Result<Self, ExitReason> {
        // Keep the interrupted routine's frame intact. The callback gets its
        // own 32-byte home area and a return address at 8 modulo 16.
        let stack = (cpu.get(Register::Rsp) & !15)
            .checked_sub(40)
            .ok_or(ExitReason::ServiceAbiViolation)?;
        Ok(Self {
            calls,
            saved: cpu.clone(),
            exit,
            stack,
        })
    }

    pub(crate) fn next(
        &mut self,
        cpu: &mut CpuState,
        memory: &mut GuestMemory,
    ) -> Result<bool, ExitReason> {
        let Some(call) = self.calls.pop_front() else {
            *cpu = self.saved.clone();
            return Ok(false);
        };
        memory
            .check_write(self.stack, 40)
            .map_err(ExitReason::MemoryFault)?;
        memory
            .write_u64(self.stack, crate::tls::TLS_CALLBACK_RETURN)
            .map_err(ExitReason::MemoryFault)?;
        *cpu = self.saved.clone();
        cpu.set(Register::Rsp, self.stack);
        cpu.set(Register::Rcx, call.args[0]);
        cpu.set(Register::Rdx, call.args[1]);
        cpu.set(Register::R8, call.args[2]);
        cpu.set(Register::R9, call.args[3]);
        cpu.rip = call.entry;
        Ok(true)
    }

    pub(crate) fn valid_return(&self, cpu: &CpuState) -> bool {
        use Register::{R12, R13, R14, R15, Rbp, Rbx, Rdi, Rsi, Rsp};
        cpu.get(Rsp) == self.stack + 8
            && cpu.gs_base == self.saved.gs_base
            && [R12, R13, R14, R15, Rbp, Rbx, Rdi, Rsi]
                .into_iter()
                .all(|reg| cpu.get(reg) == self.saved.get(reg))
            && cpu.xmm[6..] == self.saved.xmm[6..]
    }
}

struct FlsThreadExit {
    state: Arc<ServicesState>,
    id: u32,
    code: u32,
    callbacks: std::vec::IntoIter<(u64, u64)>,
}

impl CallbackTask for FlsThreadExit {
    fn resume(&mut self, _: u64, _: u64, _: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        match self.callbacks.next() {
            Some((entry, value)) => Ok(CallbackStep::Call {
                entry,
                args: [value, 0, 0, 0],
            }),
            None => Err(self.state.finish_thread_exit(self.id, self.code)),
        }
    }
}

/// Objects a blocked thread waits for, captured when it first blocked.
pub(super) struct PendingWait {
    pub(super) objects: Vec<Arc<Mutex<Waitable>>>,
    pub(super) all: bool,
    pub(super) deadline: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SrwMode {
    Exclusive,
    Shared,
}

/// Lock a condition-variable sleep released and takes back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SleepLock {
    Section(u64),
    Srw(u64, SrwMode),
}

/// How far a condition-variable sleep has come.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SleepPhase {
    Asleep,
    Woken,
    TimedOut,
}

/// Condition-variable sleep of a thread.
#[derive(Clone, Copy)]
pub(super) struct ConditionSleep {
    pub(super) variable: u64,
    pub(super) lock: SleepLock,
    pub(super) deadline: Option<u64>,
    pub(super) phase: SleepPhase,
    /// Place among the sleepers, and among the lock waiters once awake.
    pub(super) ticket: u64,
}

/// A same-process address wait. Once signaled, it stays ready until resumed.
#[derive(Clone, Copy)]
pub(super) struct AddressWait {
    pub(super) address: u64,
    pub(super) deadline: Option<u64>,
    pub(super) ticket: u64,
    pub(super) woken: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WinsockWaitKind {
    Read,
    Write,
    Accept,
}

/// What the call a thread is blocked in has to remember between retries.
pub(super) enum Pending {
    Objects(PendingWait),
    Srw {
        lock: u64,
        mode: SrwMode,
        ticket: u64,
        /// Timed mutex waits end at the deadline even without a release.
        deadline: Option<u64>,
    },
    Condition(ConditionSleep),
    Address(AddressWait),
    /// No deadline sleeps until the thread is terminated.
    Sleep(Option<u64>),
    /// A task-queue dispatch waits for work, queue termination or its timeout.
    TaskQueue {
        handle: u64,
        selector: u32,
        timeout_deadline: Option<u64>,
        deadline: Option<u64>,
    },
    /// A local named pipe server instance to become available.
    NamedPipe {
        deadline: Option<u64>,
        key: String,
    },
    /// A local mailslot read waits for a datagram or its timeout.
    Mailslot {
        deadline: Option<u64>,
        slot: u64,
    },
    /// A threadpool timer/wait callback wait. The scheduler retries when the
    /// deadline passes or another thread signals progress.
    Threadpool {
        deadline: Option<u64>,
        target: Option<(u8, u64)>,
    },
    /// A blocking synchronous named-pipe read or write transfer.
    PipeTransfer {
        instance: u64,
        server: bool,
        epoch: u64,
        writing: bool,
        write_len: usize,
    },
    /// A synchronous named-pipe transaction whose request write may already
    /// be visible while the response read is still waiting.
    PipeTransaction {
        written: bool,
        instance: u64,
        server: bool,
        epoch: u64,
        write_len: usize,
    },
    /// A CallNamedPipe client-open/write/read state machine. The deadline is
    /// used only while waiting for an instance to become available.
    PipeCall {
        handle: u64,
        written: bool,
        deadline: Option<u64>,
        key: String,
        write_len: usize,
    },
    /// A blocking ConnectNamedPipe retry waits for a client epoch change.
    PipeConnect {
        instance: u64,
    },
    /// A blocking WSAGetOverlappedResult retry waits for that operation to
    /// leave the pending table and publish its completion state.
    WinsockOverlapped {
        overlapped: u64,
    },
    /// A blocking stream/datagram read, stream write or listener accept.
    WinsockSocket {
        handle: u64,
        kind: WinsockWaitKind,
    },
    /// A user-mode synchronization barrier generation.
    SynchronizationBarrier,
}

impl Pending {
    /// Time at which the thread runs again unless something else wakes it.
    fn deadline(&self) -> Option<u64> {
        match self {
            Self::Objects(wait) => wait.deadline,
            Self::Condition(sleep) if sleep.phase == SleepPhase::Asleep => sleep.deadline,
            Self::Address(wait) if !wait.woken => wait.deadline,
            Self::Sleep(deadline) => *deadline,
            Self::TaskQueue { deadline, .. }
            | Self::NamedPipe { deadline, .. }
            | Self::Mailslot { deadline, .. }
            | Self::PipeCall { deadline, .. } => *deadline,
            Self::Threadpool { deadline, .. } => *deadline,
            Self::Srw { deadline, .. } => *deadline,
            Self::Condition(_)
            | Self::Address(_)
            | Self::PipeTransfer { .. }
            | Self::PipeTransaction { .. }
            | Self::PipeConnect { .. }
            | Self::WinsockOverlapped { .. }
            | Self::WinsockSocket { .. }
            | Self::SynchronizationBarrier => None,
        }
    }

    /// Slim lock this thread waits to own exclusively, and its place.
    fn exclusive_wait(&self) -> Option<(u64, u64)> {
        match *self {
            Self::Srw {
                lock,
                mode: SrwMode::Exclusive,
                ticket,
                ..
            } => Some((lock, ticket)),
            Self::Condition(ConditionSleep {
                lock: SleepLock::Srw(lock, SrwMode::Exclusive),
                phase: SleepPhase::Woken | SleepPhase::TimedOut,
                ticket,
                ..
            }) => Some((lock, ticket)),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct ThreadTable {
    pub(crate) threads: BTreeMap<u32, GuestThread>,
    /// Ready threads in the order they run.
    pub(crate) queue: VecDeque<u32>,
    pub(super) waits: BTreeMap<u64, Pending>,
    /// Main thread wait of a run that stopped on its budget, and the context
    /// that continues it.
    continued: Option<(CpuState, Pending)>,
    continued_notification: Option<(CpuState, ThreadNotification)>,
    slots: BTreeSet<u64>,
    last_id: u32,
    sequence: u64,
    module_catalog: super::modules::ModuleCatalog,
}

impl ThreadTable {
    pub(crate) fn ticket(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    /// End a condition-variable sleep. The thread now queues for its lock, behind
    /// the threads already waiting for it.
    pub(super) fn end_sleep(&mut self, teb: u64, phase: SleepPhase) {
        let place = self.ticket();
        if let Some(Pending::Condition(sleep)) = self.waits.get_mut(&teb) {
            (sleep.phase, sleep.ticket) = (phase, place);
        }
        if let Some(thread) = self.threads.values_mut().find(|t| t.teb == teb)
            && thread.run != RunState::Ready
        {
            thread.run = RunState::Blocked(place);
        }
    }

    /// Whether another thread that can run waits, since before `ticket`, to own
    /// the slim lock exclusively.
    pub(super) fn writer_waits(&self, lock: u64, teb: u64, ticket: u64) -> bool {
        self.threads.values().any(|thread| {
            thread.teb != teb
                && thread.suspend == 0
                && self
                    .waits
                    .get(&thread.teb)
                    .and_then(Pending::exclusive_wait)
                    .is_some_and(|(wanted, place)| wanted == lock && place < ticket)
        })
    }

    pub(super) fn id_of(&self, teb: u64) -> Option<u32> {
        self.threads
            .iter()
            .find(|(_, thread)| thread.teb == teb)
            .map(|(&id, _)| id)
    }

    fn by_object(&mut self, object: &Arc<Mutex<Waitable>>) -> Option<&mut GuestThread> {
        self.threads
            .values_mut()
            .find(|thread| Arc::ptr_eq(&thread.object, object))
    }

    /// Deadline of one thread's pending wait, if it has one.
    pub(crate) fn deadline_of(&self, id: u32) -> Option<u64> {
        let thread = self.threads.get(&id)?;
        self.waits.get(&thread.teb)?.deadline()
    }

    /// Earliest deadline of any wait that is not suspended away.
    pub(crate) fn next_deadline(&self) -> Option<u64> {
        self.threads
            .values()
            .filter(|thread| thread.suspend == 0 && thread.run != RunState::Ready)
            .filter_map(|thread| self.waits.get(&thread.teb)?.deadline())
            .min()
    }
}

/// Arguments of CreateThread, shared with the CRT `_beginthreadex` form.
pub(super) struct ThreadRequest {
    pub(super) stack: u64,
    pub(super) start: u64,
    pub(super) parameter: u64,
    pub(super) suspended: bool,
    /// `stack` is the reservation rather than the initial commitment.
    pub(super) reservation: bool,
    pub(super) id_output: u64,
}

fn map_thread(
    memory: &mut GuestMemory,
    base: u64,
    stack: u64,
    allocations: &mut Vec<u64>,
) -> Result<(), MemoryError> {
    let low = base + PAGE_SIZE;
    let top = low + stack;
    let teb = base + TEB_OFFSET;
    for (address, size, permissions) in [
        (base, PAGE_SIZE, MemoryPermissions::NO_ACCESS),
        (low, stack, MemoryPermissions::READ_WRITE),
        (top, PAGE_SIZE, MemoryPermissions::NO_ACCESS),
        (teb, TEB_SIZE, MemoryPermissions::READ_WRITE),
    ] {
        allocations.push(memory.map_thread_region(address, size as usize, permissions)?);
    }
    // A recycled TEB address must not inherit the previous thread's errno.
    let errno = memory.crt_errno_address(teb)?;
    memory.write_u32_bypass(errno, 0)?;
    memory.write_u64_bypass(teb + TEB_STACK_BASE, top)?;
    memory.write_u64_bypass(teb + TEB_STACK_LIMIT, low)?;
    memory.write_u64_bypass(teb + TEB_SELF, teb)
}

/// Populate a created worker's static TLS: the array lives in the free tail
/// of the thread slot right after the TEB, the TEB thread-local-storage
/// pointer answers it as `gs:0x58` requires, and every initial package image's
/// template becomes independent initialized storage whose slot the array
/// carries before the worker enters. Even without initial templates the array
/// is reserved so that a later runtime DLL can allocate static TLS on the
/// calling worker. The compiler-emitted access sequence —
/// index variable, `gs:0x58` array pointer, indexed slot — then reads the
/// worker's own copy exactly as it does on the initial thread.
fn prepare_worker_static_tls(
    memory: &mut GuestMemory,
    base: u64,
    templates: &[crate::module_tls::StaticTlsTemplate],
    allocations: &mut Vec<u64>,
) -> Result<(), MemoryError> {
    let teb = base + TEB_OFFSET;
    let array = teb + TEB_SIZE;
    allocations.push(memory.map_thread_region(
        array,
        crate::tls::TLS_ARRAY_SIZE,
        MemoryPermissions::READ_WRITE,
    )?);
    memory.write_u64_bypass(teb + crate::startup::TEB_TLS_POINTER, array)?;
    crate::module_tls::initialize_worker_static_tls(memory, array, templates, allocations)
}

impl ServicesState {
    /// Snapshot the TLS arrays of all other live guest threads while the
    /// scheduler is inside a single loader service. Suspended and blocked
    /// workers still own their arrays and must get the same module index.
    pub(super) fn other_static_tls_arrays(
        &self,
        caller_teb: u64,
        caller_array: u64,
        memory: &GuestMemory,
    ) -> Result<Vec<u64>, MemoryError> {
        let table = self.threads.lock().expect("guest thread table");
        let mut arrays = BTreeSet::from([caller_array]);
        for thread in table.threads.values() {
            let address = thread
                .teb
                .checked_add(crate::startup::TEB_TLS_POINTER)
                .ok_or(MemoryError::Overflow)?;
            let array = memory.read_u64(address)?;
            if thread.static_tls_array != Some(array) || array == 0 {
                return Err(MemoryError::UnmappedAddress(array));
            }
            if thread.teb == caller_teb {
                continue;
            }
            if !arrays.insert(array) {
                return Err(MemoryError::OverlappingRegion {
                    base: array,
                    size: crate::tls::TLS_ARRAY_SIZE as u64,
                });
            }
        }
        let mut previous_end = None;
        for &base in &arrays {
            if previous_end.is_some_and(|end| end > base) {
                return Err(MemoryError::OverlappingRegion {
                    base,
                    size: crate::tls::TLS_ARRAY_SIZE as u64,
                });
            }
            previous_end = Some(
                base.checked_add(crate::tls::TLS_ARRAY_SIZE as u64)
                    .ok_or(MemoryError::Overflow)?,
            );
        }
        arrays.remove(&caller_array);
        Ok(arrays.into_iter().collect())
    }

    pub(super) fn set_thread_module_catalog(&self, catalog: super::modules::ModuleCatalog) {
        self.threads
            .lock()
            .expect("guest thread table")
            .module_catalog = catalog;
    }

    /// Adopt the calling context as the main guest thread.
    pub(crate) fn attach_scheduler(
        &self,
        main: &CpuState,
        memory: &GuestMemory,
    ) -> Result<u32, ExitReason> {
        let mut table = self.threads.lock().expect("guest thread table");
        if self.hooks.attached.swap(true, Ordering::SeqCst) {
            return Err(ExitReason::ServiceAbiViolation);
        }
        let notification = match table.continued_notification.take() {
            Some((context, notification)) if context == *main => Some(notification),
            Some(_) => {
                // The caller replaced a budget-stopped continuation. Its
                // callback cannot resume without the published CPU context.
                if let Some(modules) = table.module_catalog.get() {
                    modules.end_thread_notification();
                }
                None
            }
            None => None,
        };
        // IDs are never reused, even by a later run.
        table.last_id = table.last_id.max(self.thread_id);
        table.threads.insert(
            self.thread_id,
            GuestThread {
                teb: main.gs_base,
                start_address: main.rip,
                static_tls_array: main
                    .gs_base
                    .checked_add(crate::startup::TEB_TLS_POINTER)
                    .and_then(|address| memory.read_u64(address).ok())
                    .filter(|array| *array != 0),
                cpu: Some(main.clone()),
                run: RunState::Ready,
                suspend: 0,
                affinity: 0,
                ideal_processor: 0,
                current_processor: 0,
                credit: None,
                object: Arc::new(Mutex::new(Waitable::Thread {
                    id: self.thread_id,
                    exit_code: None,
                    start_address: main.rip,
                })),
                slot: None,
                allocations: Vec::new(),
                exit: None,
                clean_exit: false,
                attach_cutoff: None,
                notification,
                apcs: VecDeque::new(),
                apc_alertable: false,
                apc_delivered: false,
                apc_running: false,
                fls_cleanup_started: false,
            },
        );
        table.queue.push_back(self.thread_id);
        if let Some((context, wait)) = table.continued.take()
            && context == *main
        {
            table.waits.insert(main.gs_base, wait);
        }
        Ok(self.thread_id)
    }

    /// Reclaim every created thread. The main thread keeps its per-thread state.
    /// `continues` is its context if the run stopped on its budget; its pending
    /// wait is then kept for that context.
    pub(crate) fn detach_scheduler(&self, memory: &mut GuestMemory, continues: Option<&CpuState>) {
        let workers: Vec<u32> = {
            let table = self.threads.lock().expect("guest thread table");
            let worker = |(&id, thread): (&u32, &GuestThread)| thread.slot.map(|_| id);
            table.threads.iter().filter_map(worker).collect()
        };
        for id in workers {
            self.end_thread(id, 0, memory);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        if let Some(context) = continues {
            let wait = table.waits.remove(&context.gs_base);
            table.continued = wait.map(|wait| (context.clone(), wait));
        }
        table.continued_notification = continues.and_then(|context| {
            table
                .threads
                .get_mut(&self.thread_id)
                .and_then(|thread| thread.notification.take())
                .map(|notification| (context.clone(), notification))
        });
        if table.continued_notification.is_none()
            && let Some(modules) = table.module_catalog.get()
        {
            modules.end_thread_notification();
        }
        table.threads.clear();
        table.queue.clear();
        table.waits.clear();
        drop(table);
        self.hooks.switch.store(SWITCH_NONE, Ordering::SeqCst);
        self.hooks.attached.store(false, Ordering::SeqCst);
    }

    pub(crate) fn has_thread_fls_callbacks(&self, teb: u64) -> bool {
        self.synch
            .lock()
            .expect("guest synchronization state")
            .has_thread_fls_callbacks(teb)
    }

    pub(super) fn start_thread_exit(
        self: &Arc<Self>,
        teb: u64,
        code: u32,
    ) -> Result<CallbackStart, ExitReason> {
        let id = {
            let mut table = self.threads.lock().expect("guest thread table");
            let id = table
                .id_of(teb)
                .ok_or(ExitReason::IllegalInstruction(0xFE))?;
            let thread = table.threads.get_mut(&id).expect("thread found above");
            // Cleanup belongs to workers and runs at most once per worker.
            if thread.notification.is_some() {
                return Err(ExitReason::ServiceAbiViolation);
            }
            if thread.slot.is_none() || thread.fls_cleanup_started {
                thread.exit = Some(code);
                thread.clean_exit = true;
                return Err(ExitReason::GuestThreadExited);
            }
            thread.fls_cleanup_started = true;
            id
        };
        let owner = self.fls_owner_key(teb);
        let mut callbacks = self
            .synch
            .lock()
            .expect("guest synchronization state")
            .take_owner_fls_callbacks(owner)
            .into_iter();
        let Some((entry, value)) = callbacks.next() else {
            return Err(self.finish_thread_exit(id, code));
        };
        Ok(CallbackStart::Call {
            task: Box::new(FlsThreadExit {
                state: Arc::clone(self),
                id,
                code,
                callbacks,
            }),
            entry,
            args: [value, 0, 0, 0],
        })
    }

    fn finish_thread_exit(&self, id: u32, code: u32) -> ExitReason {
        let mut table = self.threads.lock().expect("guest thread table");
        let Some(thread) = table.threads.get_mut(&id) else {
            return ExitReason::IllegalInstruction(0xFE);
        };
        thread.exit = Some(code);
        thread.clean_exit = true;
        ExitReason::GuestThreadExited
    }

    /// All threads except the one performing process shutdown stop before DLL
    /// process-detach notifications. No thread-exit callbacks are scheduled.
    pub(crate) fn stop_other_process_threads(&self, teb: u64, code: u32, memory: &mut GuestMemory) {
        let others: Vec<_> = self
            .threads
            .lock()
            .expect("guest thread table")
            .threads
            .iter()
            .filter_map(|(&id, thread)| (thread.teb != teb).then_some(id))
            .collect();
        for id in others {
            self.end_thread(id, code, memory);
        }
    }

    /// Signal the shutdown caller after the final DLL detach. Its stack must
    /// stay mapped until the non-returning process service has left the
    /// dispatcher. The scheduler will reclaim the remaining thread state.
    pub(crate) fn signal_process_shutdown_caller(&self, teb: u64, code: u32) {
        let caller = {
            let table = self.threads.lock().expect("guest thread table");
            table
                .id_of(teb)
                .and_then(|id| table.threads.get(&id))
                .map(|thread| Arc::clone(&thread.object))
        };
        let Some(caller) = caller else {
            return;
        };
        if let Waitable::Thread { exit_code, .. } =
            &mut *caller.lock().expect("guest waitable state")
        {
            *exit_code = Some(code);
        }
    }

    /// Record a thread's exit code, signal its object and reclaim its state.
    pub(crate) fn end_thread(&self, id: u32, code: u32, memory: &mut GuestMemory) {
        let thread = {
            let mut table = self.threads.lock().expect("guest thread table");
            let Some(thread) = table.threads.remove(&id) else {
                return;
            };
            table.queue.retain(|&queued| queued != id);
            table.waits.remove(&thread.teb);
            if let Some(slot) = thread.slot {
                table.slots.remove(&slot);
            }
            thread
        };
        // Process shutdown may have signaled this object already, before
        // the caller left the dispatcher and the scheduler reclaimed it.
        if let Waitable::Thread { exit_code, .. } =
            &mut *thread.object.lock().expect("guest waitable state")
            && exit_code.is_none()
        {
            *exit_code = Some(code);
        }
        super::async_io::cancel_thread(self, memory, thread.teb);
        super::msvc_xnotify::drain_thread_exit(self, memory, id, thread.teb);
        self.abandon_mutexes(thread.teb);
        self.pthreads
            .lock()
            .expect("pthread state")
            .retire_once_owner(thread.teb);
        self.security_tokens
            .lock()
            .expect("guest tokens")
            .retire_thread(id);
        self.retire_thread_last_error(thread.teb);
        self.com().retire_thread(thread.teb);
        self.wasapi
            .lock()
            .expect("WASAPI state")
            .retire_thread(memory, thread.teb);
        let (fiber_owners, fiber_reservations) = self
            .fibers
            .lock()
            .expect("guest fiber state")
            .retire_thread(thread.teb);
        {
            let mut synch = self.synch.lock().expect("guest synchronization state");
            for owner in fiber_owners {
                synch.retire_fls_owner(owner);
            }
            synch.retire_thread(thread.teb);
        }
        for (base, size) in fiber_reservations {
            let _ = memory.virtual_release(base, size);
        }
        memory
            .callback_frames
            .retain(|&(teb, _), _| teb != thread.teb);
        // The initial thread's array is a fixed startup mapping, so its
        // runtime TLS must be released separately when that thread exits.
        // Merely detaching the scheduler on a budget stop does not end it.
        if thread.slot.is_none()
            && let Some(array) = thread.static_tls_array
        {
            memory.release_runtime_tls_array(array);
        }
        for base in thread.allocations {
            memory.release_thread_region(base);
        }
        self.hooks.signal();
    }

    /// A lock or one-time initialization other threads may wait for changed.
    pub(super) fn wake_blocked(&self) {
        let table = self.threads.lock().expect("guest thread table");
        if table.threads.values().any(|t| t.run != RunState::Ready) {
            self.hooks.signal();
        }
    }

    /// Clock value a timeout ends at, or `None` for an infinite one.
    pub(super) fn deadline(&self, milliseconds: u32) -> Option<u64> {
        (milliseconds != INFINITE).then(|| {
            self.clock
                .performance_count()
                .saturating_add(u64::from(milliseconds) * TICKS_PER_MILLI)
        })
    }

    /// Sleep only the calling guest thread. Zero gives up the rest of its turn.
    pub(super) fn sleep_thread(&self, teb: u64, milliseconds: u32) -> Result<u64, ExitReason> {
        let mut table = self.threads.lock().expect("guest thread table");
        if let Some(Pending::Sleep(deadline)) = table.waits.get(&teb) {
            if deadline.is_none_or(|deadline| self.clock.performance_count() < deadline) {
                return Err(ExitReason::GuestBlocked);
            }
            table.waits.remove(&teb);
            return Ok(0);
        }
        if milliseconds == 0 {
            self.hooks.yield_turn();
            return Ok(0);
        }
        table
            .waits
            .insert(teb, Pending::Sleep(self.deadline(milliseconds)));
        Err(ExitReason::GuestBlocked)
    }

    /// Alertable `SleepEx`. APC delivery wins over timeout completion exactly
    /// because the injected APC frame restores the service trampoline and the
    /// retried import observes the delivery marker before completing the wait.
    pub(super) fn sleep_ex_thread(
        &self,
        teb: u64,
        milliseconds: u32,
        alertable: bool,
    ) -> Result<u64, ExitReason> {
        if super::apc::take_delivered(self, teb) {
            self.clear_sleep_wait(teb);
            super::apc::set_alertable(self, teb, false);
            return Ok(super::apc::WAIT_IO_COMPLETION);
        }
        if !self.hooks.is_attached() && !super::apc::has_pending(self, teb) {
            return super::sysinfo::sleep_typed(self, teb, milliseconds);
        }
        if !alertable {
            return self.sleep_thread(teb, milliseconds);
        }
        super::apc::set_alertable(self, teb, true);
        if super::apc::has_pending(self, teb) {
            self.arm_immediate_sleep_wait(teb);
            return Err(ExitReason::GuestBlocked);
        }
        let result = self.sleep_thread(teb, milliseconds);
        if result.is_ok() {
            super::apc::set_alertable(self, teb, false);
        }
        result
    }

    pub(super) fn arm_immediate_sleep_wait(&self, teb: u64) {
        let now = self.clock.performance_count();
        self.threads
            .lock()
            .expect("guest thread table")
            .waits
            .insert(teb, Pending::Sleep(Some(now)));
    }

    pub(super) fn clear_sleep_wait(&self, teb: u64) {
        self.threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
    }

    /// Wake the oldest thread asleep on a condition variable, or all of them. A
    /// sleep whose timeout has passed is over and takes no wake-up.
    pub(super) fn wake_condition(&self, variable: u64, all: bool) {
        let now = self.clock.performance_count();
        let mut table = self.threads.lock().expect("guest thread table");
        let mut asleep: Vec<(u64, u64)> = table
            .waits
            .iter()
            .filter_map(|(&teb, pending)| match pending {
                Pending::Condition(sleep)
                    if sleep.variable == variable
                        && sleep.phase == SleepPhase::Asleep
                        && sleep.deadline.is_none_or(|deadline| now < deadline) =>
                {
                    Some((sleep.ticket, teb))
                }
                _ => None,
            })
            .collect();
        asleep.sort_unstable();
        asleep.truncate(if all { asleep.len() } else { 1 });
        for (_, teb) in asleep {
            table.end_sleep(teb, SleepPhase::Woken);
            self.hooks.signal();
        }
    }

    /// Mark the oldest eligible address waiter, or all eligible waiters.
    /// An expired or suspended waiter does not consume a wake.
    pub(super) fn wake_address(&self, address: u64, all: bool) {
        let now = self.clock.performance_count();
        let mut table = self.threads.lock().expect("guest thread table");
        let table = &mut *table;
        let threads = &table.threads;
        let eligible = table.waits.iter_mut().filter_map(|(&teb, pending)| {
            let Pending::Address(wait) = pending else {
                return None;
            };
            (wait.address == address
                && !wait.woken
                && wait.deadline.is_none_or(|deadline| now < deadline)
                && threads
                    .values()
                    .any(|thread| thread.teb == teb && thread.suspend == 0))
            .then_some(wait)
        });
        if all {
            for wait in eligible {
                wait.woken = true;
                self.hooks.signal();
            }
        } else if let Some(wait) = eligible.min_by_key(|wait| wait.ticket) {
            wait.woken = true;
            self.hooks.signal();
        }
    }

    /// TEB of the live guest thread whose ID is `id`.
    pub(crate) fn teb_of_id(&self, id: u32) -> Option<u64> {
        self.threads
            .lock()
            .expect("guest thread table")
            .threads
            .get(&id)
            .map(|thread| thread.teb)
    }

    pub(super) fn thread_id_of(&self, teb: u64) -> u32 {
        self.threads
            .lock()
            .expect("guest thread table")
            .id_of(teb)
            .unwrap_or(self.thread_id)
    }

    /// Whether the main thread can still be named by its ID.
    pub(super) fn main_thread_alive(&self) -> bool {
        let table = self.threads.lock().expect("guest thread table");
        !self.hooks.is_attached() || table.threads.contains_key(&self.thread_id)
    }

    /// Thread object for an ID, if that thread is alive and not the main thread.
    pub(super) fn worker_object(&self, id: u32) -> Option<Arc<Mutex<Waitable>>> {
        let table = self.threads.lock().expect("guest thread table");
        table
            .threads
            .get(&id)
            .filter(|thread| thread.slot.is_some())
            .map(|thread| Arc::clone(&thread.object))
    }

    /// Thread object of the calling worker, or `None` in the main thread.
    pub(super) fn current_worker(&self, teb: u64) -> Option<Arc<Mutex<Waitable>>> {
        let table = self.threads.lock().expect("guest thread table");
        let thread = table.threads.get(&table.id_of(teb)?)?;
        thread.slot.map(|_| Arc::clone(&thread.object))
    }

    pub(super) fn create_thread(
        &self,
        teb: u64,
        memory: &mut GuestMemory,
        request: &ThreadRequest,
    ) -> Result<u64, ExitReason> {
        if self.process_shutdown_started() {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0);
        }
        if request.id_output != 0 && memory.check_write(request.id_output, 4).is_err() {
            return self.fail(teb, ERROR_NOACCESS, 0);
        }
        // Without the reservation flag the size is an initial commitment, and
        // the reservation is at least the default.
        let stack = if request.stack == 0 || !request.reservation {
            request.stack.max(DEFAULT_STACK)
        } else {
            request.stack
        };
        let Some(stack) = stack
            .checked_next_multiple_of(ALLOCATION_GRANULARITY)
            .filter(|&size| size <= MAX_STACK)
        else {
            return self.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
        };
        let mut objects = self.objects.lock().expect("guest object state");
        let mut table = self.threads.lock().expect("guest thread table");
        let handle = objects.next_handle();
        let id = table.last_id.checked_add(4);
        let (Some(handle), Some(id), true) = (handle, id, table.threads.len() < MAX_THREADS) else {
            return self.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
        };
        // A slot the guest has mapped something into is skipped.
        let tls_templates = self.static_tls_templates();
        let mut prepared = None;
        for slot in (0..2 * MAX_THREADS as u64).filter(|slot| !table.slots.contains(slot)) {
            let base = THREAD_AREA + slot * THREAD_STRIDE;
            let mut allocations = Vec::new();
            // The start routine is entered as if called: RSP is 8 modulo 16,
            // and above it are the return address and a 32-byte home area.
            let rsp = base + PAGE_SIZE + stack - 40;
            let mapped = map_thread(memory, base, stack, &mut allocations)
                .and_then(|()| memory.write_u64(rsp, THREAD_RETURN))
                .and_then(|()| {
                    prepare_worker_static_tls(memory, base, &tls_templates, &mut allocations)
                })
                .and_then(|()| {
                    crate::peb::write_thread_identity(
                        memory,
                        base + TEB_OFFSET,
                        self.process_id,
                        id,
                    )
                });
            if mapped.is_ok() {
                prepared = Some((slot, base, rsp, allocations));
                break;
            }
            for base in allocations {
                memory.release_thread_region(base);
            }
            if !matches!(mapped, Err(MemoryError::OverlappingRegion { .. })) {
                break;
            }
        }
        let Some((slot, base, rsp, allocations)) = prepared else {
            return self.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
        };
        if request.id_output != 0 {
            memory
                .write_u32(request.id_output, id)
                .map_err(ExitReason::MemoryFault)?;
        }
        let mut cpu = CpuState::new(request.start, rsp);
        cpu.gs_base = base + TEB_OFFSET;
        cpu.set(Register::Rcx, request.parameter);
        let object = Arc::new(Mutex::new(Waitable::Thread {
            id,
            exit_code: None,
            start_address: request.start,
        }));
        objects.insert_handle(
            handle,
            GuestObject::Waitable {
                state: Arc::clone(&object),
                access: THREAD_ALL_ACCESS,
            },
        );
        table.slots.insert(slot);
        table.last_id = id;
        let attach_cutoff = table
            .module_catalog
            .get()
            .map(|modules| modules.ready_epoch());
        table.threads.insert(
            id,
            GuestThread {
                teb: base + TEB_OFFSET,
                start_address: request.start,
                static_tls_array: Some(base + TEB_OFFSET + TEB_SIZE),
                cpu: Some(cpu),
                run: RunState::Ready,
                suspend: u32::from(request.suspended),
                affinity: 0,
                ideal_processor: 0,
                current_processor: 0,
                credit: None,
                object,
                slot: Some(slot),
                allocations,
                exit: None,
                clean_exit: false,
                attach_cutoff,
                notification: None,
                apcs: VecDeque::new(),
                apc_alertable: false,
                apc_delivered: false,
                apc_running: false,
                fls_cleanup_started: false,
            },
        );
        table.queue.push_back(id);
        Ok(handle)
    }

    /// Thread object and granted rights behind a handle.
    /// Close a thread object handle the way CloseHandle does, refusing any
    /// other object kind so file locks and pipe state are never corrupted
    /// through this narrower path.
    pub(crate) fn close_thread_waitable(&self, handle: u64) -> bool {
        let mut objects = self.objects.lock().expect("guest object state");
        let is_thread = matches!(
            objects.handles.get(&handle),
            Some(GuestObject::Waitable { state, .. })
                if matches!(
                    *state.lock().expect("guest waitable state"),
                    Waitable::Thread { .. }
                )
        );
        if is_thread {
            objects.handles.remove(&handle);
        }
        is_thread
    }

    pub(super) fn thread_handle(
        &self,
        teb: u64,
        handle: u64,
    ) -> Result<(Arc<Mutex<Waitable>>, u32), u32> {
        if handle == CURRENT_THREAD {
            let mut table = self.threads.lock().expect("guest thread table");
            let id = table.id_of(teb).ok_or(ERROR_INVALID_HANDLE)?;
            let thread = table.threads.get_mut(&id).ok_or(ERROR_INVALID_HANDLE)?;
            return Ok((Arc::clone(&thread.object), THREAD_ALL_ACCESS));
        }
        let objects = self.objects.lock().expect("guest object state");
        match objects.handles.get(&handle) {
            Some(GuestObject::Waitable { state, access })
                if matches!(
                    *state.lock().expect("guest waitable state"),
                    Waitable::Thread { .. }
                ) =>
            {
                Ok((Arc::clone(state), *access))
            }
            // Handles to the main thread from OpenThread name no object.
            Some(GuestObject::Thread(_)) => Err(ERROR_NOT_SUPPORTED),
            _ => Err(ERROR_INVALID_HANDLE),
        }
    }

    /// Rights granted by any handle that names a thread, the main thread too.
    fn thread_rights(&self, handle: u64) -> Result<u32, u32> {
        if handle == CURRENT_THREAD {
            return Ok(THREAD_ALL_ACCESS);
        }
        let objects = self.objects.lock().expect("guest object state");
        match objects.handles.get(&handle) {
            Some(GuestObject::Waitable { state, access })
                if matches!(
                    *state.lock().expect("guest waitable state"),
                    Waitable::Thread { .. }
                ) =>
            {
                Ok(*access)
            }
            Some(GuestObject::Thread(access)) => Ok(*access),
            _ => Err(ERROR_INVALID_HANDLE),
        }
    }

    /// Resolve a thread handle for affinity and ideal-processor services.
    /// Handles opened for the initial thread through the legacy `GuestObject::Thread`
    /// representation do not carry its identity, so they remain unsupported.
    fn affinity_target(&self, teb: u64, handle: u64) -> Result<(u32, u32), u32> {
        if handle == CURRENT_THREAD {
            let table = self.threads.lock().expect("guest thread table");
            let id = table.id_of(teb).ok_or(ERROR_INVALID_HANDLE)?;
            return Ok((id, THREAD_ALL_ACCESS));
        }
        let (object, access) = self.thread_handle(teb, handle)?;
        let id = match *object.lock().expect("guest waitable state") {
            Waitable::Thread { id, .. } => id,
            _ => return Err(ERROR_INVALID_HANDLE),
        };
        if !self
            .threads
            .lock()
            .expect("guest thread table")
            .threads
            .contains_key(&id)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        Ok((id, access))
    }

    fn effective_affinity(&self, thread: &GuestThread) -> u64 {
        let process = self.process_affinity_mask();
        if thread.affinity == 0 {
            process
        } else {
            thread.affinity & process
        }
    }

    fn group_affinity_bytes(mask: u64) -> [u8; GROUP_AFFINITY_SIZE] {
        let mut affinity = [0; GROUP_AFFINITY_SIZE];
        affinity[..8].copy_from_slice(&mask.to_le_bytes());
        affinity
    }

    /// Validate and apply a group-zero affinity. The previous mask is returned;
    /// the zero per-thread sentinel is never exposed as a guest-visible mask.
    fn set_validated_affinity(&self, teb: u64, handle: u64, mask: u64) -> Result<u64, u32> {
        let process = self.process_affinity_mask();
        if mask == 0 || mask & !process != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (id, access) = self.affinity_target(teb, handle)?;
        if access & THREAD_SET_RIGHTS == 0 || access & THREAD_QUERY_RIGHTS == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        let thread = table.threads.get_mut(&id).ok_or(ERROR_ACCESS_DENIED)?;
        let previous = self.effective_affinity(thread);
        let inherited = mask == process;
        let next = if inherited { 0 } else { mask };
        if thread.affinity != next {
            thread.affinity = next;
            drop(table);
            self.hooks.signal();
        }
        Ok(previous)
    }

    pub(crate) fn set_thread_affinity(
        &self,
        teb: u64,
        handle: u64,
        mask: u64,
    ) -> Result<u64, ExitReason> {
        match self.set_validated_affinity(teb, handle, mask) {
            Ok(previous) => Ok(previous),
            Err(error) => self.fail(teb, error, 0),
        }
    }

    fn get_group_affinity(
        &self,
        teb: u64,
        handle: u64,
        output: u64,
        memory: &mut GuestMemory,
    ) -> Result<u64, ExitReason> {
        let (id, access) = match self.affinity_target(teb, handle) {
            Ok(target) => target,
            // Detached direct startup has a real current guest thread but no
            // scheduler registration for it. The pseudo-handle still names
            // that thread; its affinity is the process mask because no
            // scheduler-visible per-thread restriction can exist there.
            Err(ERROR_INVALID_HANDLE) if handle == CURRENT_THREAD && !self.hooks.is_attached() => {
                let mask = self.process_affinity_mask();
                if memory
                    .write_bytes(output, &Self::group_affinity_bytes(mask))
                    .is_err()
                {
                    return self.fail(teb, ERROR_NOACCESS, 0);
                }
                return Ok(1);
            }
            Err(error) => return self.fail(teb, error, 0),
        };
        if access & THREAD_QUERY_RIGHTS == 0 {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0);
        }
        let mask = {
            let table = self.threads.lock().expect("guest thread table");
            table
                .threads
                .get(&id)
                .map(|thread| self.effective_affinity(thread))
                .ok_or(ERROR_ACCESS_DENIED)
        };
        let mask = match mask {
            Ok(mask) => mask,
            Err(error) => return self.fail(teb, error, 0),
        };
        if memory
            .write_bytes(output, &Self::group_affinity_bytes(mask))
            .is_err()
        {
            return self.fail(teb, ERROR_NOACCESS, 0);
        }
        Ok(1)
    }

    fn set_group_affinity(
        &self,
        teb: u64,
        handle: u64,
        requested: u64,
        previous: u64,
        memory: &mut GuestMemory,
    ) -> Result<u64, ExitReason> {
        let mut affinity = [0; GROUP_AFFINITY_SIZE];
        if memory.read_bytes(requested, &mut affinity).is_err() {
            return self.fail(teb, ERROR_NOACCESS, 0);
        }
        let mask = u64::from_le_bytes(affinity[..8].try_into().expect("eight bytes"));
        let group_valid = affinity[8..].iter().all(|&byte| byte == 0);
        if !group_valid {
            return self.fail(teb, ERROR_INVALID_PARAMETER, 0);
        }
        let (id, access) = match self.affinity_target(teb, handle) {
            Ok(target) => target,
            // A detached current thread has nowhere to store a restriction,
            // but setting its affinity to the complete process mask is the
            // documented no-op inheritance state and can succeed directly.
            Err(ERROR_INVALID_HANDLE) if handle == CURRENT_THREAD && !self.hooks.is_attached() => {
                let process = self.process_affinity_mask();
                if mask == 0 || mask & !process != 0 {
                    return self.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                if mask != process {
                    return self.fail(teb, ERROR_NOT_SUPPORTED, 0);
                }
                if previous != 0
                    && memory
                        .write_bytes(previous, &Self::group_affinity_bytes(process))
                        .is_err()
                {
                    return self.fail(teb, ERROR_NOACCESS, 0);
                }
                return Ok(1);
            }
            Err(error) => return self.fail(teb, error, 0),
        };
        if access & THREAD_SET_RIGHTS == 0 || access & THREAD_QUERY_RIGHTS == 0 {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0);
        }
        let process = self.process_affinity_mask();
        if mask == 0 || mask & !process != 0 {
            return self.fail(teb, ERROR_INVALID_PARAMETER, 0);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        let Some(thread) = table.threads.get_mut(&id) else {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0);
        };
        let old = self.effective_affinity(thread);
        if previous != 0
            && memory
                .write_bytes(previous, &Self::group_affinity_bytes(old))
                .is_err()
        {
            return self.fail(teb, ERROR_NOACCESS, 0);
        }
        let next = if mask == process { 0 } else { mask };
        if thread.affinity != next {
            thread.affinity = next;
            drop(table);
            self.hooks.signal();
        }
        Ok(1)
    }

    /// Effective placement passed to native parallel dispatch. The ideal
    /// processor remains only a hint; if affinity excludes it, the first
    /// allowed worker is the deterministic fallback.
    pub(crate) fn parallel_placement(
        &self,
        id: u32,
        worker_mask: u64,
    ) -> Option<(u64, Option<usize>)> {
        let table = self.threads.lock().expect("guest thread table");
        let thread = table.threads.get(&id)?;
        let affinity = self.effective_affinity(thread) & worker_mask;
        if affinity == 0 {
            return None;
        }
        let ideal = u64::from(thread.ideal_processor);
        let ideal = if ideal < 64 && affinity & (1 << ideal) != 0 {
            Some(ideal as usize)
        } else {
            Some(affinity.trailing_zeros() as usize)
        };
        Some((affinity, ideal))
    }

    /// Blocked threads whose source-of-truth wait state can make progress now.
    /// Parallel dispatch uses this after a service signal instead of retrying
    /// every waiter. Types without a cheap exact readiness marker remain
    /// conservative; object, SRW, barrier, task-queue, mailslot,
    /// named-pipe/connect/transaction/call, condition, address, sleep and APC
    /// waits are exact.
    pub(crate) fn parallel_progress_waiters(&self) -> Vec<u32> {
        enum WaitSnapshot {
            Objects {
                objects: Vec<Arc<Mutex<Waitable>>>,
                all: bool,
            },
            Condition(SleepPhase),
            Address(bool),
            Sleep,
            Mailslot(u64),
            TaskQueue {
                handle: u64,
                selector: u32,
            },
            NamedPipe(String),
            PipeConnect(u64),
            PipeTransfer {
                instance: u64,
                server: bool,
                epoch: u64,
                writing: bool,
                write_len: usize,
            },
            PipeTransaction {
                instance: u64,
                server: bool,
                epoch: u64,
                written: bool,
                write_len: usize,
            },
            PipeCall {
                handle: u64,
                written: bool,
                key: String,
                write_len: usize,
            },
            Threadpool {
                target: Option<(u8, u64)>,
                deadline: Option<u64>,
            },
            WinsockOverlapped(u64),
            WinsockSocket {
                handle: u64,
                kind: WinsockWaitKind,
            },
            Srw {
                lock: u64,
                mode: SrwMode,
                writer_ahead: bool,
            },
            Barrier,
        }

        let now = self.clock.performance_count();
        // The thread table may be acquired after the synchronization table in
        // service callbacks, so never lock `synch` while this guard is alive.
        // Snapshot compact scalar state and shared object ownership first,
        // then evaluate object/synchronization locks outside it.
        let snapshots = {
            let table = self.threads.lock().expect("guest thread table");
            table
                .threads
                .iter()
                .filter(|(_, thread)| thread.suspend == 0)
                .filter_map(|(&id, thread)| {
                    let pending = table.waits.get(&thread.teb)?;
                    let apc_ready = thread.apcs.iter().any(|apc| apc.special)
                        || (thread.apc_alertable && !thread.apcs.is_empty());
                    let expired = pending.deadline().is_some_and(|deadline| now >= deadline);
                    let wait = match pending {
                        Pending::Objects(wait) => WaitSnapshot::Objects {
                            objects: wait.objects.clone(),
                            all: wait.all,
                        },
                        Pending::Condition(sleep) => WaitSnapshot::Condition(sleep.phase),
                        Pending::Address(wait) => WaitSnapshot::Address(wait.woken),
                        Pending::Sleep(_) => WaitSnapshot::Sleep,
                        Pending::Mailslot { slot, .. } => WaitSnapshot::Mailslot(*slot),
                        Pending::TaskQueue {
                            handle, selector, ..
                        } => WaitSnapshot::TaskQueue {
                            handle: *handle,
                            selector: *selector,
                        },
                        Pending::NamedPipe { key, .. } => WaitSnapshot::NamedPipe(key.clone()),
                        Pending::PipeConnect { instance } => WaitSnapshot::PipeConnect(*instance),
                        Pending::PipeTransfer {
                            instance,
                            server,
                            epoch,
                            writing,
                            write_len,
                        } => WaitSnapshot::PipeTransfer {
                            instance: *instance,
                            server: *server,
                            epoch: *epoch,
                            writing: *writing,
                            write_len: *write_len,
                        },
                        Pending::PipeTransaction {
                            instance,
                            server,
                            epoch,
                            written,
                            write_len,
                        } => WaitSnapshot::PipeTransaction {
                            instance: *instance,
                            server: *server,
                            epoch: *epoch,
                            written: *written,
                            write_len: *write_len,
                        },
                        Pending::PipeCall {
                            handle,
                            written,
                            key,
                            write_len,
                            ..
                        } => WaitSnapshot::PipeCall {
                            handle: *handle,
                            written: *written,
                            key: key.clone(),
                            write_len: *write_len,
                        },
                        Pending::Srw {
                            lock, mode, ticket, ..
                        } => WaitSnapshot::Srw {
                            lock: *lock,
                            mode: *mode,
                            writer_ahead: *mode == SrwMode::Shared
                                && table.writer_waits(*lock, thread.teb, *ticket),
                        },
                        Pending::WinsockOverlapped { overlapped } => {
                            WaitSnapshot::WinsockOverlapped(*overlapped)
                        }
                        Pending::WinsockSocket { handle, kind } => WaitSnapshot::WinsockSocket {
                            handle: *handle,
                            kind: *kind,
                        },
                        Pending::SynchronizationBarrier => WaitSnapshot::Barrier,
                        Pending::Threadpool { target, deadline } => WaitSnapshot::Threadpool {
                            target: *target,
                            deadline: *deadline,
                        },
                    };
                    Some((id, thread.teb, apc_ready || expired, wait))
                })
                .collect::<Vec<_>>()
        };
        snapshots
            .into_iter()
            .filter_map(|(id, teb, already_ready, wait)| {
                let ready = already_ready
                    || match wait {
                        WaitSnapshot::Objects { objects, all } => {
                            let owner = (self.process_id, teb);
                            let readiness = objects.iter().map(|object| {
                                object.lock().expect("guest waitable state").is_ready(owner)
                            });
                            if all {
                                readiness.into_iter().all(|ready| ready)
                            } else {
                                readiness.into_iter().any(|ready| ready)
                            }
                        }
                        WaitSnapshot::Condition(phase) => phase != SleepPhase::Asleep,
                        WaitSnapshot::Address(woken) => woken,
                        WaitSnapshot::Sleep => false,
                        WaitSnapshot::Mailslot(slot) => super::mailslots::read_ready(self, slot),
                        WaitSnapshot::TaskQueue { handle, selector } => {
                            super::gdk_queue::dispatch_ready(self, handle, selector)
                        }
                        WaitSnapshot::NamedPipe(key) => super::named_pipes::wait_ready(self, &key),
                        WaitSnapshot::PipeConnect(instance) => {
                            super::named_pipes::connect_ready(self, instance)
                        }
                        WaitSnapshot::PipeTransfer {
                            instance,
                            server,
                            epoch,
                            writing,
                            write_len,
                        } => {
                            super::async_io::sync_io_cancelled(self, teb)
                                || super::named_pipes::transfer_ready(
                                    self, instance, server, epoch, writing, write_len,
                                )
                        }
                        WaitSnapshot::PipeTransaction {
                            instance,
                            server,
                            epoch,
                            written,
                            write_len,
                        } => super::named_pipes::transaction_ready(
                            self, instance, server, epoch, written, write_len,
                        ),
                        WaitSnapshot::PipeCall {
                            handle,
                            written,
                            key,
                            write_len,
                        } => super::named_pipes::call_ready(self, handle, written, &key, write_len),
                        WaitSnapshot::Threadpool { target, deadline } => {
                            super::threadpool::wait_ready(self, teb, target, deadline)
                        }
                        WaitSnapshot::WinsockOverlapped(overlapped) => {
                            super::winsock::overlapped_result_ready(self, overlapped)
                        }
                        WaitSnapshot::WinsockSocket { handle, kind } => {
                            super::winsock::socket_wait_ready(self, handle, kind)
                        }
                        WaitSnapshot::Srw {
                            lock,
                            mode,
                            writer_ahead,
                        } => super::synch::srw_can_acquire(self, lock, mode, writer_ahead),
                        WaitSnapshot::Barrier => {
                            super::synch::synchronization_barrier_released(self, teb)
                        }
                    };
                ready.then_some(id)
            })
            .collect()
    }

    /// Snapshot placement metadata for every thread in one table hold. Wake
    /// publication uses this before making a blocked dispatch lease runnable,
    /// so a waiter cannot re-enter dispatch with stale affinity.
    pub(crate) fn parallel_all_placements(&self, worker_mask: u64) -> Vec<ParallelPlacementEntry> {
        let table = self.threads.lock().expect("guest thread table");
        table
            .threads
            .iter()
            .map(|(&id, thread)| {
                let affinity = self.effective_affinity(thread) & worker_mask;
                let placement = (affinity != 0).then(|| {
                    let ideal = u64::from(thread.ideal_processor);
                    let ideal = if ideal < 64 && affinity & (1 << ideal) != 0 {
                        Some(ideal as usize)
                    } else {
                        Some(affinity.trailing_zeros() as usize)
                    };
                    (affinity, ideal)
                });
                (id, placement)
            })
            .collect()
    }

    /// Atomically snapshot ready unsuspended threads and their placement while
    /// the thread table is held once. The parallel runner must not call the
    /// per-thread helper while iterating this table, as that would recursively
    /// lock the same mutex.
    pub(crate) fn parallel_ready_placements(
        &self,
        worker_mask: u64,
    ) -> (usize, Vec<ParallelReadyPlacement>) {
        let table = self.threads.lock().expect("guest thread table");
        let count = table.threads.len();
        let placements = table
            .threads
            .iter()
            .filter(|(_, thread)| thread.suspend == 0 && matches!(thread.run, RunState::Ready))
            .map(|(&id, thread)| {
                let affinity = self.effective_affinity(thread) & worker_mask;
                let placement = (affinity != 0).then(|| {
                    let ideal = u64::from(thread.ideal_processor);
                    let ideal = if ideal < 64 && affinity & (1 << ideal) != 0 {
                        Some(ideal as usize)
                    } else {
                        Some(affinity.trailing_zeros() as usize)
                    };
                    (affinity, ideal)
                });
                (id, placement, thread.cpu.as_ref().map_or(0, |cpu| cpu.rip))
            })
            .collect();
        (count, placements)
    }

    pub(crate) fn mark_current_processor(&self, id: u32, processor: usize) {
        if let Some(thread) = self
            .threads
            .lock()
            .expect("guest thread table")
            .threads
            .get_mut(&id)
        {
            thread.current_processor = processor as u32;
        }
    }

    pub(crate) fn current_processor(&self, teb: u64) -> u32 {
        let table = self.threads.lock().expect("guest thread table");
        table
            .id_of(teb)
            .and_then(|id| table.threads.get(&id))
            .map_or(0, |thread| thread.current_processor)
    }

    pub(crate) fn set_ideal_processor(
        &self,
        teb: u64,
        handle: u64,
        ideal: u64,
    ) -> Result<u64, ExitReason> {
        const MAXIMUM_PROCESSORS: u64 = 64;
        const FAILED: u64 = u32::MAX as u64;
        let (id, access) = match self.affinity_target(teb, handle) {
            Ok(target) => target,
            Err(error) => return self.fail(teb, error, FAILED),
        };
        if access & THREAD_SET_INFORMATION == 0 {
            return self.fail(teb, ERROR_ACCESS_DENIED, FAILED);
        }
        if ideal != MAXIMUM_PROCESSORS && ideal >= u64::from(self.processor_count()) {
            return self.fail(teb, ERROR_INVALID_PARAMETER, FAILED);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        let Some(thread) = table.threads.get_mut(&id) else {
            return self.fail(teb, ERROR_ACCESS_DENIED, FAILED);
        };
        let previous = u64::from(thread.ideal_processor);
        if ideal != MAXIMUM_PROCESSORS {
            let next = ideal as u32;
            if thread.ideal_processor != next {
                thread.ideal_processor = next;
                drop(table);
                self.hooks.signal();
            }
        }
        Ok(previous)
    }

    /// Change another thread's suspend count and return the previous one.
    fn change_suspend(&self, teb: u64, handle: u64, resume: bool) -> Result<u64, ExitReason> {
        const FAILED: u64 = u32::MAX as u64;
        let (object, access) = match self.thread_handle(teb, handle) {
            Ok(found) => found,
            Err(error) => return self.fail(teb, error, FAILED),
        };
        if access & THREAD_SUSPEND_RESUME == 0 {
            return self.fail(teb, ERROR_ACCESS_DENIED, FAILED);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        let Some(thread) = table.by_object(&object) else {
            return self.fail(teb, ERROR_ACCESS_DENIED, FAILED); // terminated
        };
        let previous = thread.suspend;
        if resume {
            thread.suspend = previous.saturating_sub(1);
        } else if previous >= MAX_SUSPEND {
            return self.fail(teb, ERROR_SIGNAL_REFUSED, FAILED);
        } else {
            thread.suspend = previous + 1;
        }
        drop(table);
        self.hooks.signal();
        Ok(u64::from(previous))
    }

    fn terminate(
        &self,
        teb: u64,
        handle: u64,
        code: u32,
        memory: &mut GuestMemory,
    ) -> Result<u64, ExitReason> {
        let (object, access) = match self.thread_handle(teb, handle) {
            Ok(found) => found,
            Err(error) => return self.fail(teb, error, 0),
        };
        if access & THREAD_TERMINATE == 0 {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0);
        }
        let mut table = self.threads.lock().expect("guest thread table");
        let Some(id) = table
            .threads
            .iter()
            .find(|(_, thread)| Arc::ptr_eq(&thread.object, &object))
            .map(|(&id, _)| id)
        else {
            return self.fail(teb, ERROR_ACCESS_DENIED, 0); // already terminated
        };
        let thread = table.threads.get_mut(&id).expect("thread found above");
        if thread.teb == teb {
            thread.exit = Some(code);
            return Err(ExitReason::GuestThreadExited);
        }
        drop(table);
        self.end_thread(id, code, memory);
        Ok(1)
    }
}

// ---- typed thread-query services, one per catalog handler ----

/// GetProcessIdOfThread answers the owning process exactly as documented:
/// the one process of the machine, behind the query rights of the handle.
pub(super) fn get_process_id_of_thread_typed(
    state: &ServicesState,
    teb: u64,
    handle: u64,
) -> Result<u64, ExitReason> {
    match state.thread_rights(handle) {
        Ok(access) if access & THREAD_QUERY_RIGHTS != 0 => Ok(u64::from(state.process_id)),
        Ok(_) => state.fail(teb, ERROR_ACCESS_DENIED, 0),
        Err(error) => state.fail(teb, error, 0),
    }
}

/// GetCurrentThreadStackLimits answers the bounds of the calling thread's
/// stack from its TEB exactly as documented: the high limit is StackBase
/// and the low limit is the bottom of the mapped stack, which is also the
/// reservation because stacks are committed whole.
pub(super) fn get_current_thread_stack_limits_typed(
    memory: &mut GuestMemory,
    teb: u64,
    low_out: u64,
    high_out: u64,
) -> Result<u64, ExitReason> {
    let high = memory
        .read_u64_bypass(teb + TEB_STACK_BASE)
        .map_err(ExitReason::MemoryFault)?;
    let low = memory
        .read_u64_bypass(teb + TEB_STACK_LIMIT)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u64(low_out, low)
        .and_then(|()| memory.write_u64(high_out, high))
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

/// GetThreadGroupAffinity answers the one group's mask exactly as
/// documented: every thread may run on all the processors the guest is
/// shown, and no other affinity is modelled.
pub(super) fn get_thread_group_affinity_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    state.get_group_affinity(teb, handle, output, memory)
}

/// SetThreadGroupAffinity validates the one group exactly as documented:
/// restricting a thread to fewer processors has no meaning when guest
/// threads take turns on one host thread, so it is refused, not ignored.
pub(super) fn set_thread_group_affinity_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    requested: u64,
    previous: u64,
) -> Result<u64, ExitReason> {
    state.set_group_affinity(teb, handle, requested, previous, memory)
}

/// SwitchToThread yields the turn when another thread is ready and not
/// suspended, and answers whether such a thread exists.
pub(super) fn switch_to_thread_typed(state: &ServicesState, teb: u64) -> Result<u64, ExitReason> {
    let table = state.threads.lock().expect("guest thread table");
    let current = table.id_of(teb);
    let other = table.threads.iter().any(|(&id, thread)| {
        Some(id) != current && thread.run == RunState::Ready && thread.suspend == 0
    });
    drop(table);
    if other {
        state.hooks.yield_turn();
    }
    Ok(u64::from(other))
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let s = Arc::clone(state);
    registry.register(KERNEL32, "CreateThread", move |args, cpu, memory| {
        let arg = |index| args.get(index, memory).map_err(ExitReason::MemoryFault);
        let attributes = arg(0)?;
        let flags = arg(4)? as u32;
        let request = ThreadRequest {
            stack: arg(1)?,
            start: arg(2)?,
            parameter: arg(3)?,
            suspended: flags & CREATE_SUSPENDED != 0,
            reservation: flags & STACK_SIZE_PARAM_IS_A_RESERVATION != 0,
            id_output: arg(5)?,
        };
        if !s.hooks.is_attached() || attributes != 0 {
            return s.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
        }
        if flags & !(CREATE_SUSPENDED | STACK_SIZE_PARAM_IS_A_RESERVATION) != 0 {
            return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
        }
        s.create_thread(cpu.gs_base, memory, &request)
    });

    let s = Arc::clone(state);
    registry.register_callback_task(
        KERNEL32,
        "ExitThread",
        ServiceStatus::Partial,
        move |args, teb, _, _| s.start_thread_exit(teb, args.rcx as u32),
    );

    let s = Arc::clone(state);
    registry.register(KERNEL32, "TerminateThread", move |args, cpu, memory| {
        s.terminate(cpu.gs_base, args.rcx, args.rdx as u32, memory)
    });

    let s = Arc::clone(state);
    registry.register(KERNEL32, "GetExitCodeThread", move |args, cpu, memory| {
        let (object, access) = match s.thread_handle(cpu.gs_base, args.rcx) {
            Ok(found) => found,
            Err(error) => return s.fail(cpu.gs_base, error, 0),
        };
        if access & THREAD_QUERY_RIGHTS == 0 {
            return s.fail(cpu.gs_base, ERROR_ACCESS_DENIED, 0);
        }
        let code = match &*object.lock().expect("guest waitable state") {
            Waitable::Thread { exit_code, .. } => exit_code.unwrap_or(STILL_ACTIVE),
            _ => return s.fail(cpu.gs_base, ERROR_INVALID_HANDLE, 0),
        };
        if memory.write_u32(args.rdx, code).is_err() {
            return s.fail(cpu.gs_base, ERROR_NOACCESS, 0);
        }
        Ok(1)
    });

    for (symbol, resume) in [("SuspendThread", false), ("ResumeThread", true)] {
        let s = Arc::clone(state);
        registry.register(KERNEL32, symbol, move |args, cpu, _| {
            s.change_suspend(cpu.gs_base, args.rcx, resume)
        });
    }

    for symbol in [
        "CreateThread",
        "ExitThread",
        "TerminateThread",
        "GetExitCodeThread",
        "SuspendThread",
        "ResumeThread",
    ] {
        registry.alias(PROCESS_THREADS_V1, KERNEL32, symbol);
        registry.set_status(KERNEL32, symbol, ServiceStatus::Partial);
    }
    const _: () = assert!(THREAD_ALL_ACCESS & SYNCHRONIZE != 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_progress_waiters_follow_source_state_not_broadcasts() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let memory = GuestMemory::new();
        let mut main = CpuState::new(0x1000, 0x2000);
        main.gs_base = 0x3000;
        let main_id = state.attach_scheduler(&main, &memory).unwrap();
        let object = Arc::new(Mutex::new(Waitable::Event {
            manual_reset: true,
            signaled: false,
        }));
        state.threads.lock().unwrap().waits.insert(
            main.gs_base,
            Pending::Objects(PendingWait {
                objects: vec![Arc::clone(&object)],
                all: false,
                deadline: None,
            }),
        );
        assert_eq!(state.parallel_progress_waiters(), Vec::<u32>::new());
        object
            .lock()
            .unwrap()
            .is_ready((state.process_id, main.gs_base));
        match &mut *object.lock().unwrap() {
            Waitable::Event { signaled, .. } => *signaled = true,
            _ => unreachable!(),
        }
        assert_eq!(state.parallel_progress_waiters(), vec![main_id]);
    }

    #[test]
    fn parallel_progress_waiters_distinguish_condition_sleep_and_apc_readiness() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let memory = GuestMemory::new();
        let mut main = CpuState::new(0x1000, 0x2000);
        main.gs_base = 0x3000;
        let main_id = state.attach_scheduler(&main, &memory).unwrap();
        state.threads.lock().unwrap().waits.insert(
            main.gs_base,
            Pending::Condition(ConditionSleep {
                variable: 0x5000,
                lock: SleepLock::Section(0x6000),
                deadline: None,
                phase: SleepPhase::Asleep,
                ticket: 0,
            }),
        );
        assert_eq!(state.parallel_progress_waiters(), Vec::<u32>::new());
        state.threads.lock().unwrap().waits.insert(
            main.gs_base,
            Pending::Condition(ConditionSleep {
                variable: 0x5000,
                lock: SleepLock::Section(0x6000),
                deadline: None,
                phase: SleepPhase::Woken,
                ticket: 0,
            }),
        );
        assert_eq!(state.parallel_progress_waiters(), vec![main_id]);

        state
            .threads
            .lock()
            .unwrap()
            .waits
            .insert(main.gs_base, Pending::Sleep(None));
        assert_eq!(state.parallel_progress_waiters(), Vec::<u32>::new());
        let mut table = state.threads.lock().unwrap();
        let thread = table.threads.get_mut(&main_id).unwrap();
        thread.apcs.push_back(super::super::apc::PendingApc {
            kind: super::super::apc::ApcKind::User,
            special: true,
            entry: 0x7000,
            args: [0; 4],
        });
        drop(table);
        assert_eq!(state.parallel_progress_waiters(), vec![main_id]);
    }

    #[test]
    fn parallel_progress_waiters_track_srw_and_barrier_readiness_exactly() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x6000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut main = CpuState::new(0x1000, 0x2000);
        main.gs_base = 0x3000;
        let main_id = state.attach_scheduler(&main, &memory).unwrap();

        // An exclusive SRW waiter cannot progress while another owner holds
        // the lock, and becomes an exact candidate when the owner releases it.
        super::super::synch::initialize_srw(&state, &mut memory, 0x6000).unwrap();
        assert!(
            super::super::synch::try_acquire_srw(
                &state,
                &mut memory,
                0x6000,
                0x4000,
                SrwMode::Exclusive,
            )
            .unwrap()
        );
        state.threads.lock().unwrap().waits.insert(
            main.gs_base,
            Pending::Srw {
                lock: 0x6000,
                mode: SrwMode::Exclusive,
                ticket: 0,
                deadline: None,
            },
        );
        assert_eq!(state.parallel_progress_waiters(), Vec::<u32>::new());
        super::super::synch::release_srw(&state, &mut memory, 0x6000, 0x4000, SrwMode::Exclusive)
            .unwrap();
        assert_eq!(state.parallel_progress_waiters(), vec![main_id]);

        // A barrier waiter is not a candidate for unrelated signals; only the
        // generation completion represented in synchronization state is one.
        state.threads.lock().unwrap().waits.remove(&main.gs_base);
        super::super::synch::initialize_synchronization_barrier(
            &state,
            &mut memory,
            0x3000,
            0x6100,
            2,
            0,
        )
        .unwrap();
        assert!(matches!(
            super::super::synch::enter_synchronization_barrier(
                &state,
                &mut memory,
                main.gs_base,
                0x6100,
                0,
            ),
            Err(ExitReason::GuestBlocked)
        ));
        assert_eq!(state.parallel_progress_waiters(), Vec::<u32>::new());
        assert_eq!(
            super::super::synch::enter_synchronization_barrier(
                &state,
                &mut memory,
                0x4000,
                0x6100,
                0,
            )
            .unwrap(),
            1
        );
        assert_eq!(state.parallel_progress_waiters(), vec![main_id]);
    }

    #[test]
    fn shutdown_caller_stays_mapped_until_scheduler_reclaims_it() {
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let mut memory = GuestMemory::new();
        let mut main = CpuState::new(0x1000, 0x2000);
        main.gs_base = 0x3000;
        let main_id = state.attach_scheduler(&main, &memory).unwrap();
        let handle = state
            .create_thread(
                main.gs_base,
                &mut memory,
                &ThreadRequest {
                    stack: 0,
                    start: 0x1000,
                    parameter: 0,
                    suspended: false,
                    reservation: false,
                    id_output: 0,
                },
            )
            .unwrap();
        assert_ne!(handle, 0);
        let (teb, rsp, caller) = {
            let table = state.threads.lock().unwrap();
            let (_, worker) = table
                .threads
                .iter()
                .find(|(id, _)| **id != main_id)
                .unwrap();
            (
                worker.teb,
                worker.cpu.as_ref().unwrap().get(Register::Rsp),
                Arc::clone(&worker.object),
            )
        };
        assert!(matches!(
            *caller.lock().unwrap(),
            Waitable::Thread {
                exit_code: None,
                ..
            }
        ));
        state.stop_other_process_threads(teb, 37, &mut memory);
        state.signal_process_shutdown_caller(teb, 37);
        assert!(matches!(
            *caller.lock().unwrap(),
            Waitable::Thread {
                exit_code: Some(37),
                ..
            }
        ));
        assert_eq!(memory.read_u64(rsp), Ok(THREAD_RETURN));
        state.detach_scheduler(&mut memory, None);
        assert!(memory.read_u64(rsp).is_err());
        assert!(matches!(
            *caller.lock().unwrap(),
            Waitable::Thread {
                exit_code: Some(37),
                ..
            }
        ));
    }
}
