// SPDX-License-Identifier: GPL-3.0-or-later

//! Partial Win32 thread-pool pools, callback environments, work/timer/wait
//! objects, cleanup groups, transient callback instances and legacy timer
//! queues.
//!
//! Xenora models this as a synthetic cooperative queue: callbacks run on the
//! scheduler's guest thread at explicit threadpool waits or service wait/yield
//! boundaries. No host worker thread is created, callbacks do not run in
//! parallel, and pool priorities/limits are bounded metadata rather than
//! Windows scheduling fidelity. Timers use the guest clock. Wait objects poll
//! their target handle at cooperative boundaries; finite timeouts are fixed
//! when the wait is armed. This is enough for bounded import resolution and
//! callback sequencing, but it is not a Windows thread-pool implementation.
//! Legacy queue/timer handles and their WAITORTIMERCALLBACK ABI remain
//! distinct from the modern objects even though both use this cooperative
//! pump.

use super::events::{TICKS_PER_MILLI, WAIT_TIMEOUT};
use super::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS,
    ERROR_NOT_ENOUGH_MEMORY, ServicesState,
};
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, ImportRegistry};
use crate::memory::{GuestMemory, MemoryError};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

const MAX_POOLS: usize = 64;
const MAX_CLEANUP_GROUPS: usize = 64;
const MAX_OBJECTS: usize = 1024;
const MAX_SIMPLE_PENDING: usize = 1024;
const MAX_INSTANCES: usize = 1024;
const MAX_FINALIZERS: usize = 32;
const ENVIRON_SIZE: u32 = 72;
const ENVIRON_VERSION: u32 = 3;
const TP_CALLBACK_PRIORITY_NORMAL: u32 = 1;
const TP_WAIT_TARGET_TIMER: u8 = 1;
const TP_WAIT_TARGET_IO: u8 = 2;
const TP_WAIT_TARGET_WAIT: u8 = 3;
const TP_WAIT_TARGET_LEGACY_QUEUE: u8 = 4;
const TP_WAIT_TARGET_LEGACY_TIMER: u8 = 5;
const TP_WAIT_TARGET_CLEANUP_GROUP: u8 = 6;

#[derive(Clone, Copy, Debug)]
struct Environment {
    pool: u64,
    cleanup_group: u64,
    cleanup_cancel: u64,
    priority: u32,
    long_function: bool,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            pool: 0,
            cleanup_group: 0,
            cleanup_cancel: 0,
            priority: TP_CALLBACK_PRIORITY_NORMAL,
            long_function: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PoolObject {
    minimum: u32,
    maximum: u32,
    closed: bool,
}

#[derive(Clone, Copy, Debug)]
struct CleanupGroupObject {
    closed: bool,
    closing: bool,
}

#[derive(Clone, Copy, Debug)]
struct WorkObject {
    callback: u64,
    context: u64,
    pending: u64,
    running: u64,
    closed: bool,
    environment: Environment,
}

#[derive(Clone, Copy, Debug)]
struct TimerObject {
    callback: u64,
    context: u64,
    due: Option<u64>,
    period_ms: u32,
    pending: u32,
    running: u32,
    closed: bool,
    environment: Environment,
}

#[derive(Clone, Copy, Debug)]
struct WaitObject {
    callback: u64,
    context: u64,
    wait_handle: Option<u64>,
    timeout_deadline: Option<u64>,
    pending: u32,
    running: u32,
    closed: bool,
    environment: Environment,
}

#[derive(Clone, Copy, Debug)]
struct IoObject {
    file: u64,
    callback: u64,
    context: u64,
    armed: u32,
    pending: u32,
    running: u32,
    closed: bool,
    environment: Environment,
}

#[derive(Clone, Copy, Debug)]
struct IoCompletion {
    io: u64,
    overlapped: u64,
    result: u32,
    bytes: u32,
}

struct LegacyTimerQueueObject {
    deleting: bool,
    completion: Option<super::events::GuestEvent>,
    deletion_complete: bool,
}

struct LegacyTimerObject {
    queue: u64,
    callback: u64,
    parameter: u64,
    due: Option<u64>,
    period_ms: u32,
    pending: u32,
    running: u32,
    closed: bool,
    completion_events: Vec<super::events::GuestEvent>,
    deletion_wait: bool,
    deletion_complete: bool,
}

#[derive(Clone, Copy, Debug)]
struct SimpleObject {
    callback: u64,
    context: u64,
    environment: Environment,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Finalizer {
    Event(u64),
    Mutex(u64),
    Semaphore(u64, u32),
    CriticalSection(u64),
    Library(u64),
}

#[derive(Debug)]
pub(crate) struct CallbackInstance {
    pub(crate) active: bool,
    pub(crate) finalizers: Vec<Finalizer>,
    pub(crate) may_run_long: bool,
    pub(crate) disassociated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InvocationKind {
    Work,
    Simple,
    Timer,
    LegacyTimer,
    Io,
    Wait,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Invocation {
    pub(crate) kind: InvocationKind,
    pub(crate) object: u64,
    pub(crate) callback: u64,
    pub(crate) context: u64,
    pub(crate) wait_result: u32,
    pub(crate) long_function: bool,
    pub(crate) cleanup_group: u64,
    overlapped: u64,
    bytes: u32,
}

#[derive(Default)]
pub(crate) struct ThreadpoolState {
    next_id: u64,
    pools: BTreeMap<u64, PoolObject>,
    cleanup_groups: BTreeMap<u64, CleanupGroupObject>,
    cleanup_cancellations: BTreeMap<u64, VecDeque<(u64, u64)>>,
    cleanup_active: BTreeMap<u64, u64>,
    works: BTreeMap<u64, WorkObject>,
    queue: VecDeque<(u64, u64)>,
    simple_queue: VecDeque<SimpleObject>,
    timers: BTreeMap<u64, TimerObject>,
    timer_queue: VecDeque<u64>,
    legacy_queues: BTreeMap<u64, LegacyTimerQueueObject>,
    legacy_timers: BTreeMap<u64, LegacyTimerObject>,
    legacy_timer_queue: VecDeque<u64>,
    legacy_signals: VecDeque<super::events::GuestEvent>,
    waits: BTreeMap<u64, WaitObject>,
    wait_queue: VecDeque<u64>,
    ios: BTreeMap<u64, IoObject>,
    io_queue: VecDeque<IoCompletion>,
    next_instance: u64,
    pub(crate) instances: BTreeMap<u64, CallbackInstance>,
    module_catalog: super::modules::ModuleCatalog,
    trampolines: crate::imports::DynamicTrampolines,
}

impl ThreadpoolState {
    fn object_count(&self) -> usize {
        self.works.len()
            + self.timers.len()
            + self.legacy_timers.len()
            + self.waits.len()
            + self.ios.len()
    }

    fn create_work(
        &mut self,
        callback: u64,
        context: u64,
        environment: Environment,
    ) -> Option<u64> {
        if self.object_count() >= MAX_OBJECTS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.works.insert(
            id,
            WorkObject {
                callback,
                context,
                pending: 0,
                running: 0,
                closed: false,
                environment,
            },
        );
        Some(id)
    }

    /// Add `count` submissions atomically. The queue stores a count beside
    /// the object instead of one node per submission, so a guest-sized bulk
    /// count cannot allocate proportional host storage. Overflow is checked
    /// before either the object or the queue changes.
    fn submit_work(&mut self, id: u64, count: u64) -> bool {
        if count == 0 {
            return self.works.contains_key(&id);
        }
        let Some(work) = self.works.get_mut(&id) else {
            return false;
        };
        let Some(pending) = work.pending.checked_add(count) else {
            return false;
        };
        if let Some((back_id, back_count)) = self.queue.back_mut()
            && *back_id == id
        {
            let Some(next) = back_count.checked_add(count) else {
                return false;
            };
            *back_count = next;
        } else {
            self.queue.push_back((id, count));
        }
        work.pending = pending;
        true
    }

    fn cancel_work_pending(&mut self, id: u64) {
        let Some(work) = self.works.get_mut(&id) else {
            return;
        };
        work.pending = 0;
        self.queue.retain(|(queued, _)| *queued != id);
        self.maybe_remove_work(id);
    }

    fn close_work(&mut self, id: u64) {
        let Some(work) = self.works.get_mut(&id) else {
            return;
        };
        // Closing an object individually revokes cleanup-group membership even
        // when a pending or running callback keeps the object alive temporarily.
        work.environment.cleanup_group = 0;
        work.environment.cleanup_cancel = 0;
        work.closed = true;
        self.maybe_remove_work(id);
    }

    fn maybe_remove_work(&mut self, id: u64) {
        let remove = self
            .works
            .get(&id)
            .is_some_and(|work| work.closed && work.pending == 0 && work.running == 0);
        if remove {
            self.works.remove(&id);
        }
    }

    fn pop_work(&mut self, target: u64) -> Option<(u64, u64, u64, bool, u64)> {
        let index = self.queue.iter().position(|(id, _)| *id == target)?;
        let (id, count) = *self.queue.get(index)?;
        if count == 1 {
            self.queue.remove(index);
        } else {
            self.queue[index].1 = count - 1;
        }
        let work = self.works.get_mut(&id)?;
        work.pending = work.pending.saturating_sub(1);
        work.running = work.running.saturating_add(1);
        Some((
            id,
            work.callback,
            work.context,
            work.environment.long_function,
            work.environment.cleanup_group,
        ))
    }

    fn finish_work(&mut self, id: u64) {
        let Some(work) = self.works.get_mut(&id) else {
            return;
        };
        work.running = work.running.saturating_sub(1);
        self.maybe_remove_work(id);
    }

    fn create_timer(
        &mut self,
        callback: u64,
        context: u64,
        environment: Environment,
    ) -> Option<u64> {
        if self.object_count() >= MAX_OBJECTS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.timers.insert(
            id,
            TimerObject {
                callback,
                context,
                due: None,
                period_ms: 0,
                pending: 0,
                running: 0,
                closed: false,
                environment,
            },
        );
        Some(id)
    }

    fn set_timer(&mut self, id: u64, due: Option<u64>, period_ms: u32) -> Option<bool> {
        let timer = self.timers.get_mut(&id)?;
        let cancelled = timer.pending > 0;
        timer.due = due;
        timer.period_ms = period_ms;
        timer.pending = 0;
        self.timer_queue.retain(|queued| *queued != id);
        if due.is_some() {
            timer.pending = 1;
            self.timer_queue.push_back(id);
        }
        self.maybe_remove_timer(id);
        Some(cancelled)
    }

    fn cancel_timer_pending(&mut self, id: u64) {
        let Some(timer) = self.timers.get_mut(&id) else {
            return;
        };
        timer.pending = 0;
        timer.due = None;
        self.timer_queue.retain(|queued| *queued != id);
        self.maybe_remove_timer(id);
    }

    fn close_timer(&mut self, id: u64) {
        let Some(timer) = self.timers.get_mut(&id) else {
            return;
        };
        // Closing an object individually revokes cleanup-group membership even
        // when a pending or running callback keeps the object alive temporarily.
        timer.environment.cleanup_group = 0;
        timer.environment.cleanup_cancel = 0;
        timer.closed = true;
        timer.due = None;
        timer.pending = 0;
        self.timer_queue.retain(|queued| *queued != id);
        self.maybe_remove_timer(id);
    }

    fn maybe_remove_timer(&mut self, id: u64) {
        let remove = self
            .timers
            .get(&id)
            .is_some_and(|timer| timer.closed && timer.pending == 0 && timer.running == 0);
        if remove {
            self.timers.remove(&id);
        }
    }

    fn pop_timer(&mut self, target: u64, now: u64) -> Option<(u64, u64, u64, bool, u64)> {
        let index = self.timer_queue.iter().position(|id| {
            *id == target
                && self.timers.get(id).is_some_and(|timer| {
                    timer.pending > 0 && timer.due.is_some_and(|due| due <= now)
                })
        })?;
        let id = self.timer_queue.remove(index)?;
        let timer = self.timers.get_mut(&id)?;
        timer.pending = 0;
        timer.running = timer.running.saturating_add(1);
        Some((
            id,
            timer.callback,
            timer.context,
            timer.environment.long_function,
            timer.environment.cleanup_group,
        ))
    }

    fn finish_timer(&mut self, id: u64, now: u64) {
        let Some(timer) = self.timers.get_mut(&id) else {
            return;
        };
        timer.running = timer.running.saturating_sub(1);
        let group_closing = timer.environment.cleanup_group != 0
            && self
                .cleanup_groups
                .get(&timer.environment.cleanup_group)
                .is_some_and(|group| group.closing);
        if !timer.closed && !group_closing && timer.period_ms > 0 && timer.due.is_some() {
            let period_ticks = u64::from(timer.period_ms).saturating_mul(TICKS_PER_MILLI);
            let next_due = now.saturating_add(period_ticks.max(1));
            timer.due = Some(next_due);
            timer.pending = 1;
            self.timer_queue.push_back(id);
        } else if timer.pending == 0 {
            timer.due = None;
            self.maybe_remove_timer(id);
        }
    }

    fn create_wait(
        &mut self,
        callback: u64,
        context: u64,
        environment: Environment,
    ) -> Option<u64> {
        if self.object_count() >= MAX_OBJECTS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.waits.insert(
            id,
            WaitObject {
                callback,
                context,
                wait_handle: None,
                timeout_deadline: None,
                pending: 0,
                running: 0,
                closed: false,
                environment,
            },
        );
        Some(id)
    }

    /// Arm or disarm one wait and report whether a queued callback was
    /// recalled. `timeout_deadline` is already on the guest performance-clock
    /// base; `None` means no timeout, not a zero timeout.
    fn set_wait(&mut self, id: u64, handle: u64, timeout_deadline: Option<u64>) -> Option<bool> {
        let wait = self.waits.get_mut(&id)?;
        let cancelled = wait.pending > 0;
        wait.wait_handle = if handle == 0 { None } else { Some(handle) };
        wait.timeout_deadline = timeout_deadline;
        wait.pending = 0;
        self.wait_queue.retain(|queued| *queued != id);
        if handle != 0 {
            wait.pending = 1;
            self.wait_queue.push_back(id);
        }
        self.maybe_remove_wait(id);
        Some(cancelled)
    }

    fn cancel_wait_pending(&mut self, id: u64) {
        let Some(wait) = self.waits.get_mut(&id) else {
            return;
        };
        wait.pending = 0;
        wait.wait_handle = None;
        self.wait_queue.retain(|queued| *queued != id);
        self.maybe_remove_wait(id);
    }

    fn close_wait(&mut self, id: u64) {
        let Some(wait) = self.waits.get_mut(&id) else {
            return;
        };
        // Closing an object individually revokes cleanup-group membership even
        // when a pending or running callback keeps the object alive temporarily.
        wait.environment.cleanup_group = 0;
        wait.environment.cleanup_cancel = 0;
        wait.closed = true;
        wait.pending = 0;
        wait.wait_handle = None;
        self.wait_queue.retain(|queued| *queued != id);
        self.maybe_remove_wait(id);
    }

    fn maybe_remove_wait(&mut self, id: u64) {
        let remove = self
            .waits
            .get(&id)
            .is_some_and(|wait| wait.closed && wait.pending == 0 && wait.running == 0);
        if remove {
            self.waits.remove(&id);
        }
    }

    fn pop_wait_ready(
        &mut self,
        target: u64,
        state: &ServicesState,
        teb: u64,
        now: u64,
    ) -> Option<(u64, u64, u64, u32, bool, u64)> {
        let index = self.wait_queue.iter().position(|id| *id == target)?;
        let id = *self.wait_queue.get(index)?;
        let wait = *self.waits.get(&id)?;
        if wait.pending == 0 {
            return None;
        }
        let handle = wait.wait_handle?;
        let result = super::events::wait_for_objects(state, teb, &[handle], false, 0).ok()?;
        let wait_result = if result == 0 {
            0
        } else if result == WAIT_TIMEOUT
            && wait
                .timeout_deadline
                .is_some_and(|deadline| deadline <= now)
        {
            WAIT_TIMEOUT
        } else {
            return None;
        };
        self.wait_queue.remove(index);
        let wait_mut = self.waits.get_mut(&id)?;
        wait_mut.pending = 0;
        wait_mut.running = wait_mut.running.saturating_add(1);
        Some((
            id,
            wait_mut.callback,
            wait_mut.context,
            wait_result as u32,
            wait_mut.environment.long_function,
            wait_mut.environment.cleanup_group,
        ))
    }

    fn wait_deadline(&self, target: u64, now: u64) -> Option<u64> {
        let wait = self.waits.get(&target)?;
        if wait.pending == 0 || wait.wait_handle.is_none() {
            return None;
        }
        let _ = now;
        wait.timeout_deadline
    }

    fn finish_wait(&mut self, id: u64) {
        let Some(wait) = self.waits.get_mut(&id) else {
            return;
        };
        wait.running = wait.running.saturating_sub(1);
        wait.wait_handle = None;
        wait.timeout_deadline = None;
        self.maybe_remove_wait(id);
    }

    fn create_io(
        &mut self,
        file: u64,
        callback: u64,
        context: u64,
        environment: Environment,
    ) -> Option<u64> {
        if self.object_count() >= MAX_OBJECTS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.ios.insert(
            id,
            IoObject {
                file,
                callback,
                context,
                armed: 0,
                pending: 0,
                running: 0,
                closed: false,
                environment,
            },
        );
        Some(id)
    }

    fn start_io(&mut self, id: u64) -> bool {
        let Some(io) = self.ios.get_mut(&id) else {
            return false;
        };
        if io.closed || io.armed == u32::MAX {
            return false;
        }
        io.armed += 1;
        true
    }

    fn cancel_io_start(&mut self, id: u64) -> bool {
        let Some(io) = self.ios.get_mut(&id) else {
            return false;
        };
        if io.armed == 0 {
            return false;
        }
        io.armed -= 1;
        true
    }

    fn close_io(&mut self, id: u64) {
        let Some(io) = self.ios.get_mut(&id) else {
            return;
        };
        io.closed = true;
        io.armed = 0;
        io.environment.cleanup_group = 0;
        io.environment.cleanup_cancel = 0;
        self.maybe_remove_io(id);
    }

    fn cancel_io_pending(&mut self, id: u64) {
        let Some(io) = self.ios.get_mut(&id) else {
            return;
        };
        io.pending = 0;
        self.io_queue.retain(|completion| completion.io != id);
        self.maybe_remove_io(id);
    }

    fn maybe_remove_io(&mut self, id: u64) {
        let remove = self
            .ios
            .get(&id)
            .is_some_and(|io| io.closed && io.pending == 0 && io.running == 0);
        if remove {
            self.ios.remove(&id);
        }
    }

    fn pop_io(&mut self, target: u64) -> Option<Invocation> {
        let index = self
            .io_queue
            .iter()
            .position(|completion| completion.io == target)?;
        let completion = *self.io_queue.get(index)?;
        let io = self.ios.get(&target)?;
        if io.pending == 0 {
            return None;
        }
        self.io_queue.remove(index);
        let io = self.ios.get_mut(&target)?;
        io.pending = io.pending.saturating_sub(1);
        io.running = io.running.saturating_add(1);
        Some(Invocation {
            kind: InvocationKind::Io,
            object: target,
            callback: io.callback,
            context: io.context,
            wait_result: completion.result,
            long_function: io.environment.long_function,
            cleanup_group: io.environment.cleanup_group,
            overlapped: completion.overlapped,
            bytes: completion.bytes,
        })
    }

    fn pop_first_io(&mut self) -> Option<Invocation> {
        let target = *self.io_queue.front().map(|completion| &completion.io)?;
        self.pop_io(target)
    }

    fn finish_io(&mut self, id: u64) {
        let Some(io) = self.ios.get_mut(&id) else {
            return;
        };
        io.running = io.running.saturating_sub(1);
        self.maybe_remove_io(id);
    }

    fn create_legacy_queue(&mut self) -> Option<u64> {
        if self.legacy_queues.len() >= MAX_POOLS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.legacy_queues.insert(
            id,
            LegacyTimerQueueObject {
                deleting: false,
                completion: None,
                deletion_complete: false,
            },
        );
        Some(id)
    }

    fn legacy_queue_valid(&self, queue: u64) -> bool {
        queue == 0
            || self
                .legacy_queues
                .get(&queue)
                .is_some_and(|queue| !queue.deleting)
    }

    fn create_legacy_timer(
        &mut self,
        queue: u64,
        callback: u64,
        parameter: u64,
        due: u64,
        period_ms: u32,
    ) -> Option<u64> {
        if self.object_count() >= MAX_OBJECTS || !self.legacy_queue_valid(queue) {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.legacy_timers.insert(
            id,
            LegacyTimerObject {
                queue,
                callback,
                parameter,
                due: Some(due),
                period_ms,
                pending: 1,
                running: 0,
                closed: false,
                completion_events: Vec::new(),
                deletion_wait: false,
                deletion_complete: false,
            },
        );
        self.legacy_timer_queue.push_back(id);
        Some(id)
    }

    /// Re-arm a legacy timer. The boolean is false for the documented no-op
    /// case of a one-shot timer which already expired; the service still
    /// reports success in that case.
    fn change_legacy_timer(&mut self, id: u64, due: u64, period_ms: u32) -> Option<bool> {
        let timer = self.legacy_timers.get_mut(&id)?;
        if timer.closed {
            return None;
        }
        if timer.period_ms == 0 && timer.pending == 0 && timer.running == 0 && timer.due.is_none() {
            return Some(false);
        }
        timer.due = Some(due);
        timer.period_ms = period_ms;
        if timer.pending == 0 {
            timer.pending = 1;
            self.legacy_timer_queue.push_back(id);
        }
        Some(true)
    }

    fn cancel_legacy_timer(&mut self, id: u64) {
        let Some(timer) = self.legacy_timers.get_mut(&id) else {
            return;
        };
        timer.closed = true;
        timer.pending = 0;
        timer.due = None;
        self.legacy_timer_queue.retain(|queued| *queued != id);
        self.maybe_remove_legacy_timer(id);
    }

    fn cancel_legacy_queue_timers(&mut self, queue: u64, now: u64) {
        let ids: Vec<u64> = self
            .legacy_timers
            .iter()
            .filter_map(|(&id, timer)| (timer.queue == queue).then_some(id))
            .collect();
        for id in ids {
            if let Some(timer) = self.legacy_timers.get_mut(&id) {
                // Expiration conceptually moves a legacy timer out of the
                // pending state even when the cooperative pump has not yet
                // selected its callback. Queue deletion cancels future
                // pending timers, but cannot erase that outstanding callback.
                let expired_pending = timer.pending > 0 && timer.due.is_some_and(|due| due <= now);
                timer.closed = true;
                if !expired_pending {
                    timer.pending = 0;
                    timer.due = None;
                }
            }
        }
        self.legacy_timer_queue.retain(|id| {
            self.legacy_timers
                .get(id)
                .is_some_and(|timer| timer.queue != queue || timer.pending > 0)
        });
        for id in self.legacy_timers.keys().copied().collect::<Vec<_>>() {
            self.maybe_remove_legacy_timer(id);
        }
    }

    fn maybe_remove_legacy_timer(&mut self, id: u64) {
        let remove = self.legacy_timers.get(&id).is_some_and(|timer| {
            timer.closed
                && timer.pending == 0
                && timer.running == 0
                && !timer.deletion_wait
                && timer.completion_events.is_empty()
        });
        if remove {
            self.legacy_timers.remove(&id);
        }
    }

    /// Running callbacks plus matured callbacks retained through deletion.
    /// Ordinary future pending entries have already been canceled at that
    /// point, so any remaining pending entry is outstanding work rather than
    /// a cancelable future timer.
    fn legacy_queue_busy(&self, queue: u64) -> bool {
        self.legacy_timers
            .values()
            .any(|timer| timer.queue == queue && (timer.running > 0 || timer.pending > 0))
    }

    fn complete_legacy_queue_if_idle(&mut self, queue: u64) {
        if self.legacy_queue_busy(queue) {
            return;
        }
        let mut remove_queue = false;
        if let Some(state) = self.legacy_queues.get_mut(&queue)
            && state.deleting
            && !state.deletion_complete
        {
            if let Some(event) = state.completion.take() {
                self.legacy_signals.push_back(event);
                remove_queue = true;
            } else {
                state.deletion_complete = true;
            }
        }
        if remove_queue {
            self.legacy_queues.remove(&queue);
        }
    }

    fn pop_first_legacy_timer(&mut self, now: u64) -> Option<Invocation> {
        let index = self.legacy_timer_queue.iter().position(|id| {
            self.legacy_timers.get(id).is_some_and(|timer| {
                timer.pending > 0
                    && timer.due.is_some_and(|due| due <= now)
                    && (timer.closed || self.legacy_queue_valid(timer.queue))
            })
        })?;
        let id = self.legacy_timer_queue.remove(index)?;
        let timer = self.legacy_timers.get_mut(&id)?;
        timer.pending = 0;
        timer.running = timer.running.saturating_add(1);
        Some(Invocation {
            kind: InvocationKind::LegacyTimer,
            object: id,
            callback: timer.callback,
            context: timer.parameter,
            wait_result: 1,
            long_function: false,
            cleanup_group: 0,
            overlapped: 0,
            bytes: 0,
        })
    }

    fn finish_legacy_timer(&mut self, id: u64, now: u64) {
        let Some(queue) = self.legacy_timers.get(&id).map(|timer| timer.queue) else {
            return;
        };
        let queue_live = self.legacy_queue_valid(queue);
        {
            let Some(timer) = self.legacy_timers.get_mut(&id) else {
                return;
            };
            timer.running = timer.running.saturating_sub(1);
            if !timer.closed && queue_live && timer.period_ms > 0 && timer.due.is_some() {
                let period_ticks = u64::from(timer.period_ms).saturating_mul(TICKS_PER_MILLI);
                timer.due = Some(now.saturating_add(period_ticks.max(1)));
                timer.pending = 1;
                self.legacy_timer_queue.push_back(id);
            } else if timer.pending == 0 {
                timer.due = None;
            }
            if timer.running == 0 {
                if !timer.completion_events.is_empty() {
                    self.legacy_signals
                        .extend(timer.completion_events.drain(..));
                }
                if timer.closed && timer.deletion_wait {
                    timer.deletion_complete = true;
                }
            }
        }
        self.maybe_remove_legacy_timer(id);
        self.complete_legacy_queue_if_idle(queue);
    }

    fn create_pool(&mut self) -> Option<u64> {
        if self.pools.len() >= MAX_POOLS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.pools.insert(
            id,
            PoolObject {
                minimum: 0,
                maximum: 500,
                closed: false,
            },
        );
        Some(id)
    }

    fn create_cleanup_group(&mut self) -> Option<u64> {
        if self.cleanup_groups.len() >= MAX_CLEANUP_GROUPS {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.cleanup_groups.insert(
            id,
            CleanupGroupObject {
                closed: false,
                closing: false,
            },
        );
        Some(id)
    }

    fn queue_simple(&mut self, callback: u64, context: u64, environment: Environment) -> bool {
        if callback == 0 || self.simple_queue.len() >= MAX_SIMPLE_PENDING {
            return false;
        }
        self.simple_queue.push_back(SimpleObject {
            callback,
            context,
            environment,
        });
        true
    }

    fn pop_first_work(&mut self) -> Option<Invocation> {
        let index = self
            .queue
            .iter()
            .enumerate()
            .min_by_key(|(_, (id, _))| {
                self.works
                    .get(id)
                    .map_or(TP_CALLBACK_PRIORITY_NORMAL, |work| {
                        work.environment.priority
                    })
            })
            .map(|(index, _)| index)?;
        let (id, count) = *self.queue.get(index)?;
        if count == 1 {
            self.queue.remove(index);
        } else {
            self.queue[index].1 = count - 1;
        }
        let work = self.works.get_mut(&id)?;
        work.pending = work.pending.saturating_sub(1);
        work.running = work.running.saturating_add(1);
        Some(Invocation {
            kind: InvocationKind::Work,
            object: id,
            callback: work.callback,
            context: work.context,
            wait_result: 0,
            long_function: work.environment.long_function,
            cleanup_group: work.environment.cleanup_group,
            overlapped: 0,
            bytes: 0,
        })
    }

    fn pop_first_timer(&mut self, now: u64) -> Option<Invocation> {
        let index = self
            .timer_queue
            .iter()
            .enumerate()
            .filter(|(_, id)| {
                self.timers.get(id).is_some_and(|timer| {
                    timer.pending > 0 && timer.due.is_some_and(|due| due <= now)
                })
            })
            .min_by_key(|(_, id)| {
                self.timers
                    .get(id)
                    .map_or(TP_CALLBACK_PRIORITY_NORMAL, |timer| {
                        timer.environment.priority
                    })
            })
            .map(|(index, _)| index)?;
        let id = self.timer_queue.remove(index)?;
        let timer = self.timers.get_mut(&id)?;
        timer.pending = 0;
        timer.running = timer.running.saturating_add(1);
        Some(Invocation {
            kind: InvocationKind::Timer,
            object: id,
            callback: timer.callback,
            context: timer.context,
            wait_result: 0,
            long_function: timer.environment.long_function,
            cleanup_group: timer.environment.cleanup_group,
            overlapped: 0,
            bytes: 0,
        })
    }

    fn pop_first_wait(&mut self, state: &ServicesState, teb: u64, now: u64) -> Option<Invocation> {
        for index in 0..self.wait_queue.len() {
            let id = *self.wait_queue.get(index)?;
            let wait = *self.waits.get(&id)?;
            if wait.pending == 0 {
                continue;
            }
            let Some(handle) = wait.wait_handle else {
                continue;
            };
            let result = super::events::wait_for_objects(state, teb, &[handle], false, 0).ok()?;
            let wait_result = if result == 0 {
                0
            } else if result == WAIT_TIMEOUT
                && wait
                    .timeout_deadline
                    .is_some_and(|deadline| deadline <= now)
            {
                WAIT_TIMEOUT
            } else {
                continue;
            };
            self.wait_queue.remove(index);
            let wait_mut = self.waits.get_mut(&id)?;
            wait_mut.pending = 0;
            wait_mut.running = wait_mut.running.saturating_add(1);
            return Some(Invocation {
                kind: InvocationKind::Wait,
                object: id,
                callback: wait_mut.callback,
                context: wait_mut.context,
                wait_result: wait_result as u32,
                long_function: wait_mut.environment.long_function,
                cleanup_group: wait_mut.environment.cleanup_group,
                overlapped: 0,
                bytes: 0,
            });
        }
        None
    }

    /// Earliest timer deadline that can make callbacks ready while every
    /// thread is otherwise asleep. The cooperative scheduler includes this in
    /// its idle wake set so a finite object wait does not skip a matured timer.
    pub(crate) fn next_deadline(&self) -> Option<u64> {
        let timer = self
            .timer_queue
            .iter()
            .filter_map(|id| self.timers.get(id))
            .filter(|timer| timer.pending > 0)
            .filter_map(|timer| timer.due)
            .min();
        let legacy_timer = self
            .legacy_timer_queue
            .iter()
            .filter_map(|id| self.legacy_timers.get(id))
            .filter(|timer| timer.pending > 0 && !timer.closed)
            .filter_map(|timer| timer.due)
            .min();
        let wait = self
            .wait_queue
            .iter()
            .filter_map(|id| self.waits.get(id))
            .filter(|wait| wait.pending > 0)
            .filter_map(|wait| wait.timeout_deadline)
            .min();
        timer.into_iter().chain(legacy_timer).chain(wait).min()
    }

    /// Pop one globally ready callback. The order is deterministic: simple
    /// submissions, work FIFO, due timers, then signaled waits. Timers and
    /// waits whose deadline has not arrived stay queued for later scheduler
    /// turns.
    pub(crate) fn pop_ready(
        &mut self,
        state: &ServicesState,
        teb: u64,
        now: u64,
    ) -> Option<Invocation> {
        while let Some(event) = self.legacy_signals.pop_front() {
            event.signal(&state.hooks);
        }
        let simple_index = self
            .simple_queue
            .iter()
            .enumerate()
            .min_by_key(|(_, simple)| simple.environment.priority)
            .map(|(index, _)| index);
        if let Some(simple) = simple_index.and_then(|index| self.simple_queue.remove(index)) {
            return Some(Invocation {
                kind: InvocationKind::Simple,
                object: 0,
                callback: simple.callback,
                context: simple.context,
                wait_result: 0,
                long_function: simple.environment.long_function,
                cleanup_group: simple.environment.cleanup_group,
                overlapped: 0,
                bytes: 0,
            });
        }
        self.pop_first_work()
            .or_else(|| self.pop_first_timer(now))
            .or_else(|| self.pop_first_legacy_timer(now))
            .or_else(|| self.pop_first_io())
            .or_else(|| self.pop_first_wait(state, teb, now))
    }

    pub(crate) fn begin_instance(&mut self, may_run_long: bool) -> Option<u64> {
        if self.instances.len() >= MAX_INSTANCES {
            return None;
        }
        let id = self.next_instance.checked_add(1)?;
        self.next_instance = id;
        self.instances.insert(
            id,
            CallbackInstance {
                active: true,
                finalizers: Vec::new(),
                may_run_long,
                disassociated: false,
            },
        );
        Some(id)
    }

    pub(crate) fn finish_instance(&mut self, instance: u64) -> (Vec<Finalizer>, bool) {
        let Some(instance) = self.instances.remove(&instance) else {
            return (Vec::new(), false);
        };
        (instance.finalizers, instance.disassociated)
    }

    fn finish_invocation(&mut self, invocation: Invocation, now: u64) {
        match invocation.kind {
            InvocationKind::Work => self.finish_work(invocation.object),
            InvocationKind::Timer => self.finish_timer(invocation.object, now),
            InvocationKind::LegacyTimer => self.finish_legacy_timer(invocation.object, now),
            InvocationKind::Io => self.finish_io(invocation.object),
            InvocationKind::Wait => self.finish_wait(invocation.object),
            InvocationKind::Simple => {}
        }
    }

    fn start_cleanup_activity(&mut self, group: u64) {
        if group != 0 {
            *self.cleanup_active.entry(group).or_insert(0) += 1;
        }
    }

    fn finish_cleanup_activity(&mut self, group: u64) {
        if group == 0 {
            return;
        }
        if let Some(count) = self.cleanup_active.get_mut(&group) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.cleanup_active.remove(&group);
            }
        }
    }

    /// Snapshot the cleanup callbacks of every explicit object that is still a
    /// member of `group`. Microsoft documents this callback as a destructor for
    /// each current member, not merely as a cancellation notification. Simple
    /// submissions have no exposed object and are included only when they are
    /// canceled while still pending; once started, their implicit object has
    /// already been automatically released by the thread pool.
    fn cleanup_member_callbacks(&self, group: u64, include_simple: bool) -> Vec<(u64, u64)> {
        let mut callbacks: Vec<(u64, u64)> = self
            .works
            .values()
            .filter(|work| work.environment.cleanup_group == group)
            .map(|work| (work.environment.cleanup_cancel, work.context))
            .chain(
                self.timers
                    .values()
                    .filter(|timer| timer.environment.cleanup_group == group)
                    .map(|timer| (timer.environment.cleanup_cancel, timer.context)),
            )
            .chain(
                self.ios
                    .values()
                    .filter(|io| io.environment.cleanup_group == group)
                    .map(|io| (io.environment.cleanup_cancel, io.context)),
            )
            .chain(
                self.waits
                    .values()
                    .filter(|wait| wait.environment.cleanup_group == group)
                    .map(|wait| (wait.environment.cleanup_cancel, wait.context)),
            )
            .collect();
        if include_simple {
            callbacks.extend(
                self.simple_queue
                    .iter()
                    .filter(|simple| simple.environment.cleanup_group == group)
                    .map(|simple| (simple.environment.cleanup_cancel, simple.context)),
            );
        }
        callbacks.retain(|(callback, _)| *callback != 0);
        callbacks
    }

    /// Cancel pending members of one cleanup group. Objects already running are
    /// left to finish; close-members blocks until they do.
    fn cancel_cleanup_group(&mut self, group: u64) {
        let work_ids: Vec<u64> = self
            .works
            .iter()
            .filter_map(|(&id, work)| {
                (work.environment.cleanup_group == group && work.pending > 0).then_some(id)
            })
            .collect();
        for id in work_ids {
            self.cancel_work_pending(id);
        }
        let timer_ids: Vec<u64> = self
            .timers
            .iter()
            .filter_map(|(&id, timer)| {
                (timer.environment.cleanup_group == group && timer.pending > 0).then_some(id)
            })
            .collect();
        for id in timer_ids {
            self.cancel_timer_pending(id);
        }
        let io_ids: Vec<u64> = self
            .ios
            .iter()
            .filter_map(|(&id, io)| {
                (io.environment.cleanup_group == group && io.pending > 0).then_some(id)
            })
            .collect();
        for id in io_ids {
            self.cancel_io_pending(id);
        }
        let wait_ids: Vec<u64> = self
            .waits
            .iter()
            .filter_map(|(&id, wait)| {
                (wait.environment.cleanup_group == group && wait.pending > 0).then_some(id)
            })
            .collect();
        for id in wait_ids {
            self.cancel_wait_pending(id);
        }
        self.simple_queue
            .retain(|simple| simple.environment.cleanup_group != group);
    }

    /// Release every object that still belongs to `group`. Close-members only
    /// reaches this point once no pending or running callback remains, so the
    /// handles can disappear immediately rather than leaking until the guest
    /// closes each object individually. Membership is copied at creation;
    /// objects not in the group are unaffected.
    fn release_cleanup_group(&mut self, group: u64) {
        let work_ids: Vec<u64> = self
            .works
            .iter()
            .filter_map(|(&id, work)| (work.environment.cleanup_group == group).then_some(id))
            .collect();
        let timer_ids: Vec<u64> = self
            .timers
            .iter()
            .filter_map(|(&id, timer)| (timer.environment.cleanup_group == group).then_some(id))
            .collect();
        let io_ids: Vec<u64> = self
            .ios
            .iter()
            .filter_map(|(&id, io)| (io.environment.cleanup_group == group).then_some(id))
            .collect();
        let wait_ids: Vec<u64> = self
            .waits
            .iter()
            .filter_map(|(&id, wait)| (wait.environment.cleanup_group == group).then_some(id))
            .collect();
        self.works
            .retain(|_, work| work.environment.cleanup_group != group);
        self.timers
            .retain(|_, timer| timer.environment.cleanup_group != group);
        self.ios
            .retain(|_, io| io.environment.cleanup_group != group);
        self.io_queue
            .retain(|completion| !io_ids.contains(&completion.io));
        self.waits
            .retain(|_, wait| wait.environment.cleanup_group != group);
        self.queue.retain(|(id, _)| !work_ids.contains(id));
        self.timer_queue.retain(|id| !timer_ids.contains(id));
        self.wait_queue.retain(|id| !wait_ids.contains(id));
        if let Some(group_state) = self.cleanup_groups.get_mut(&group) {
            group_state.closing = false;
        }
    }

    fn module_tools(
        &self,
    ) -> (
        super::modules::ModuleCatalog,
        crate::imports::DynamicTrampolines,
    ) {
        (self.module_catalog.clone(), self.trampolines.clone())
    }
}

#[derive(Debug)]
enum EnvironmentRead {
    Invalid,
    Memory(crate::memory::MemoryError),
}

/// Read the public x64 `TP_CALLBACK_ENVIRON_V3` layout. The union at offset
/// 56 is eight-byte aligned on Win64; `CallbackPriority` is at 64 and `Size`
/// at 68, for a total size of 72.
fn read_environment_memory(
    memory: &GuestMemory,
    pcbe: u64,
) -> Result<Environment, EnvironmentRead> {
    if pcbe == 0 {
        return Ok(Environment::default());
    }
    let read32 = |offset: u64| {
        let address = pcbe.checked_add(offset).ok_or(MemoryError::Overflow)?;
        memory.read_u32(address)
    };
    let read64 = |offset: u64| {
        let address = pcbe.checked_add(offset).ok_or(MemoryError::Overflow)?;
        memory.read_u64(address)
    };
    let version = read32(0);
    let size = read32(68);
    let (version, size) = match (version, size) {
        (Ok(version), Ok(size)) => (version, size),
        (Err(error), _) | (_, Err(error)) => return Err(EnvironmentRead::Memory(error)),
    };
    if version != ENVIRON_VERSION || size != ENVIRON_SIZE {
        return Err(EnvironmentRead::Invalid);
    }
    let values: Result<Vec<u64>, _> = [8, 16, 24].map(read64).into_iter().collect();
    let values = values.map_err(EnvironmentRead::Memory)?;
    let flags = read32(56).map_err(EnvironmentRead::Memory)?;
    let priority = read32(64).map_err(EnvironmentRead::Memory)?;
    if priority > 2 {
        return Err(EnvironmentRead::Invalid);
    }
    Ok(Environment {
        pool: values[0],
        cleanup_group: values[1],
        cleanup_cancel: values[2],
        priority,
        long_function: flags & 1 != 0,
    })
}

fn validate_environment(tp: &ThreadpoolState, environment: &Environment) -> bool {
    (environment.pool == 0
        || tp
            .pools
            .get(&environment.pool)
            .is_some_and(|pool| !pool.closed))
        && (environment.cleanup_group == 0
            || tp
                .cleanup_groups
                .get(&environment.cleanup_group)
                .is_some_and(|group| !group.closed))
}

/// Whether any object or one-shot submission still belongs to `group` and has
/// pending or running callback work. The environment is copied at object
/// creation, matching the Win32 cleanup-group membership rule.
fn cleanup_group_busy(tp: &ThreadpoolState, group: u64) -> bool {
    tp.cleanup_active.contains_key(&group)
        || tp
            .simple_queue
            .iter()
            .any(|simple| simple.environment.cleanup_group == group)
        || tp.works.values().any(|work| {
            work.environment.cleanup_group == group && (work.pending > 0 || work.running > 0)
        })
        || tp.timers.values().any(|timer| {
            timer.environment.cleanup_group == group && (timer.pending > 0 || timer.running > 0)
        })
        || tp
            .ios
            .values()
            .any(|io| io.environment.cleanup_group == group && (io.pending > 0 || io.running > 0))
        || tp.waits.values().any(|wait| {
            wait.environment.cleanup_group == group && (wait.pending > 0 || wait.running > 0)
        })
}

/// Whether one armed wait-object member can be selected by the cooperative
/// pump right now. This mirrors `pop_first_wait`, including its treatment of
/// inaccessible handles as not yet pumpable rather than as completion.
fn wait_callback_pending_ready(
    state: &ServicesState,
    teb: u64,
    wait: &WaitObject,
    now: u64,
) -> bool {
    if wait.pending == 0 {
        return false;
    }
    let Some(handle) = wait.wait_handle else {
        return false;
    };
    let Some(ready) = super::events::peek_wait_handle_ready(state, teb, handle) else {
        return false;
    };
    ready
        || wait
            .timeout_deadline
            .is_some_and(|deadline| deadline <= now)
}

/// Pending cleanup-group work that a cooperative service boundary can pump
/// immediately. Running work is deliberately absent here: it becomes visible
/// through its completion edge instead of a polling retry.
fn cleanup_group_pumpable(
    tp: &ThreadpoolState,
    state: &ServicesState,
    teb: u64,
    group: u64,
    now: u64,
) -> bool {
    tp.simple_queue
        .iter()
        .any(|simple| simple.environment.cleanup_group == group)
        || tp
            .works
            .values()
            .any(|work| work.environment.cleanup_group == group && work.pending > 0)
        || tp.timers.values().any(|timer| {
            timer.environment.cleanup_group == group
                && timer.pending > 0
                && timer.due.is_some_and(|due| due <= now)
        })
        || tp
            .ios
            .values()
            .any(|io| io.environment.cleanup_group == group && io.pending > 0)
        || tp.waits.values().any(|wait| {
            wait.environment.cleanup_group == group
                && wait_callback_pending_ready(state, teb, wait, now)
        })
}

fn cleanup_group_close_ready(
    tp: &ThreadpoolState,
    state: &ServicesState,
    teb: u64,
    group: u64,
    now: u64,
) -> bool {
    !tp.cleanup_groups.contains_key(&group)
        || !cleanup_group_busy(tp, group)
        || cleanup_group_pumpable(tp, state, teb, group, now)
}

fn cleanup_group_close_settled(tp: &ThreadpoolState, group: u64) -> bool {
    !tp.cleanup_groups.contains_key(&group) || !cleanup_group_busy(tp, group)
}

fn read_environment(
    memory: &GuestMemory,
    pcbe: u64,
) -> Result<Result<Environment, u32>, ExitReason> {
    match read_environment_memory(memory, pcbe) {
        Ok(environment) => Ok(Ok(environment)),
        Err(EnvironmentRead::Invalid) => Ok(Err(ERROR_INVALID_PARAMETER)),
        Err(EnvironmentRead::Memory(error)) => Err(ExitReason::MemoryFault(error)),
    }
}

fn read_filetime_due(
    state: &ServicesState,
    memory: &GuestMemory,
    pft: u64,
) -> Result<Option<u64>, ExitReason> {
    if pft == 0 {
        return Ok(None);
    }
    let raw = memory.read_u64(pft).map_err(ExitReason::MemoryFault)? as i64;
    let now_perf = state.clock.performance_count();
    if raw > 0 {
        let now_ft = state.clock.now_filetime() as i64;
        let delta = (raw - now_ft).max(0) as u64;
        Ok(Some(now_perf.saturating_add(delta)))
    } else if raw == 0 {
        Ok(Some(now_perf))
    } else {
        let delta = raw.unsigned_abs();
        Ok(Some(now_perf.saturating_add(delta)))
    }
}

/// Queue one threadpool-I/O completion notification for the oldest armed I/O
/// object bound to `handle`. Win32 makes failure to call `StartThreadpoolIo`
/// undefined for the application; the deterministic model simply ignores such
/// a completion rather than corrupting state.
pub(crate) fn queue_io_completion(
    state: &ServicesState,
    handle: u64,
    overlapped: u64,
    result: u32,
    bytes: u32,
) {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if tp.io_queue.len() >= MAX_SIMPLE_PENDING {
        return;
    }
    let Some(id) = tp
        .ios
        .iter()
        .filter_map(|(&id, io)| (io.file == handle && !io.closed && io.armed > 0).then_some(id))
        .next()
    else {
        return;
    };
    let Some(io) = tp.ios.get_mut(&id) else {
        return;
    };
    io.armed -= 1;
    io.pending = io.pending.saturating_add(1);
    tp.io_queue.push_back(IoCompletion {
        io: id,
        overlapped,
        result,
        bytes,
    });
    drop(tp);
    state.hooks.signal();
}

#[derive(Clone, Copy, Debug)]
enum Drain {
    Any,
    Work(u64),
    Timer(u64),
    Io(u64),
    Wait(u64),
}

fn work_invocation(
    (id, callback, context, long_function, cleanup_group): (u64, u64, u64, bool, u64),
) -> Invocation {
    Invocation {
        kind: InvocationKind::Work,
        object: id,
        callback,
        context,
        wait_result: 0,
        long_function,
        cleanup_group,
        overlapped: 0,
        bytes: 0,
    }
}

fn timer_invocation(
    (id, callback, context, long_function, cleanup_group): (u64, u64, u64, bool, u64),
) -> Invocation {
    Invocation {
        kind: InvocationKind::Timer,
        object: id,
        callback,
        context,
        wait_result: 0,
        long_function,
        cleanup_group,
        overlapped: 0,
        bytes: 0,
    }
}

fn wait_invocation(
    (id, callback, context, wait_result, long_function, cleanup_group): (
        u64,
        u64,
        u64,
        u32,
        bool,
        u64,
    ),
) -> Invocation {
    Invocation {
        kind: InvocationKind::Wait,
        object: id,
        callback,
        context,
        wait_result,
        long_function,
        cleanup_group,
        overlapped: 0,
        bytes: 0,
    }
}

fn pop_drain(state: &Arc<ServicesState>, drain: Drain, teb: u64) -> Option<Invocation> {
    let now = state.clock.performance_count();
    let mut tp = state.threadpool().lock().expect("threadpool state");
    match drain {
        Drain::Any => tp.pop_ready(state, teb, now),
        Drain::Work(work) => tp.pop_work(work).map(work_invocation),
        Drain::Timer(timer) => tp.pop_timer(timer, now).map(timer_invocation),
        Drain::Io(io) => tp.pop_io(io),
        Drain::Wait(wait) => tp
            .pop_wait_ready(wait, state, teb, now)
            .map(wait_invocation),
    }
}

fn invocation_args(instance: u64, invocation: Invocation) -> [u64; 4] {
    if invocation.kind == InvocationKind::LegacyTimer {
        // WAITORTIMERCALLBACK receives the caller-supplied parameter first
        // and TRUE in TimerOrWaitFired for every legacy timer-queue callback.
        return [invocation.context, 1, 0, 0];
    }
    if invocation.kind == InvocationKind::Io {
        return [
            instance,
            invocation.context,
            invocation.overlapped,
            u64::from(invocation.wait_result),
        ];
    }
    [
        instance,
        invocation.context,
        invocation.object,
        u64::from(invocation.wait_result),
    ]
}

fn io_stack(invocation: Invocation) -> ([u64; 2], usize) {
    if invocation.kind == InvocationKind::Io {
        ([u64::from(invocation.bytes), invocation.object], 2)
    } else {
        ([0; 2], 0)
    }
}

fn start_invocation(
    state: &Arc<ServicesState>,
    drain: Drain,
    invocation: Invocation,
) -> Result<CallbackStart, ExitReason> {
    let instance = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.begin_instance(invocation.long_function)
    };
    let Some(instance) = instance else {
        let now = state.clock.performance_count();
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.finish_invocation(invocation, now);
        return Ok(CallbackStart::Return(0));
    };
    {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.start_cleanup_activity(invocation.cleanup_group);
    }
    let args = invocation_args(instance, invocation);
    let (io_stack, io_stack_len) = io_stack(invocation);
    Ok(CallbackStart::Call {
        task: Box::new(PumpTask {
            state: Arc::clone(state),
            drain,
            active: Some((invocation, instance)),
            finishing: None,
            cleanup_pending: None,
            finalizers: VecDeque::new(),
            nested: None,
            io_stack,
            io_stack_len,
        }),
        entry: invocation.callback,
        args,
    })
}

/// One threadpool callback chain. Besides finishing object accounting, it owns
/// the transient callback instance, runs its return finalizers in registration
/// order and composes the runtime-unload task when `FreeLibrary` is such a
/// finalizer.
struct PumpTask {
    state: Arc<ServicesState>,
    drain: Drain,
    active: Option<(Invocation, u64)>,
    finishing: Option<Invocation>,
    cleanup_pending: Option<u64>,
    finalizers: VecDeque<Finalizer>,
    nested: Option<Box<dyn CallbackTask>>,
    io_stack: [u64; 2],
    io_stack_len: usize,
}

impl PumpTask {
    fn start_finalizer(
        &mut self,
        finalizer: Finalizer,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<Option<(u64, [u64; 4])>, ExitReason> {
        match finalizer {
            Finalizer::Event(handle) => {
                let _ = super::events::set_or_reset_event_typed(&self.state, teb, handle, true)?;
                Ok(None)
            }
            Finalizer::Mutex(handle) => {
                let _ = super::events::release_mutex_typed(&self.state, teb, handle)?;
                Ok(None)
            }
            Finalizer::Semaphore(handle, count) => {
                let _ = super::events::release_semaphore_typed(
                    &self.state,
                    memory,
                    teb,
                    handle,
                    count as i32,
                    0,
                )?;
                Ok(None)
            }
            Finalizer::CriticalSection(section) => {
                super::synch::leave_critical_section(&self.state, memory, teb, section)?;
                Ok(None)
            }
            Finalizer::Library(module) => {
                let (catalog, trampolines) = {
                    let tp = self.state.threadpool().lock().expect("threadpool state");
                    tp.module_tools()
                };
                if catalog.get().is_none() {
                    return Ok(None);
                }
                match super::modules::start_free_library(
                    catalog,
                    trampolines,
                    &self.state,
                    module,
                    teb,
                    memory,
                )? {
                    CallbackStart::Return(_) => Ok(None),
                    CallbackStart::Call { task, entry, args } => {
                        self.nested = Some(task);
                        Ok(Some((entry, args)))
                    }
                }
            }
        }
    }

    fn finish_active(&mut self) {
        self.io_stack_len = 0;
        if let Some((invocation, instance)) = self.active.take() {
            let (finalizers, disassociated) = {
                let mut tp = self.state.threadpool().lock().expect("threadpool state");
                tp.finish_instance(instance)
            };
            self.finalizers.extend(finalizers);
            if disassociated {
                // Object waits stop tracking the callback here, but Microsoft
                // explicitly keeps the thread associated with the object's
                // cleanup group until the callback returns. Keep a separate
                // cleanup activity count for that longer lifetime.
                let now = self.state.clock.performance_count();
                {
                    let mut tp = self.state.threadpool().lock().expect("threadpool state");
                    tp.finish_invocation(invocation, now);
                }
                self.state.hooks.signal();
                self.cleanup_pending = Some(invocation.cleanup_group);
            } else {
                self.finishing = Some(invocation);
            }
        }
    }

    fn finish_invocation(&mut self) {
        let completed = {
            let mut tp = self.state.threadpool().lock().expect("threadpool state");
            let mut completed = false;
            if let Some(invocation) = self.finishing.take() {
                let now = self.state.clock.performance_count();
                tp.finish_invocation(invocation, now);
                tp.finish_cleanup_activity(invocation.cleanup_group);
                completed = true;
            }
            if let Some(group) = self.cleanup_pending.take() {
                tp.finish_cleanup_activity(group);
                completed = true;
            }
            completed
        };
        if completed {
            self.state.hooks.signal();
        }
    }
}

impl CallbackTask for PumpTask {
    fn stack_arguments(&self) -> &[u64] {
        &self.io_stack[..self.io_stack_len]
    }

    fn resume(
        &mut self,
        result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let mut result = result;
        loop {
            if let Some(mut nested) = self.nested.take() {
                match nested.resume(result, teb, memory)? {
                    CallbackStep::Call { entry, args } => {
                        self.nested = Some(nested);
                        return Ok(CallbackStep::Call { entry, args });
                    }
                    CallbackStep::Return(_) => {
                        result = 0;
                        continue;
                    }
                }
            }
            self.finish_active();
            if let Some(finalizer) = self.finalizers.pop_front() {
                if let Some((entry, args)) = self.start_finalizer(finalizer, teb, memory)? {
                    return Ok(CallbackStep::Call { entry, args });
                }
                continue;
            }
            self.finish_invocation();
            let Some(next) = pop_drain(&self.state, self.drain, teb) else {
                return Ok(CallbackStep::Return(0));
            };
            let instance = {
                let mut tp = self.state.threadpool().lock().expect("threadpool state");
                tp.begin_instance(next.long_function)
            };
            let Some(instance) = instance else {
                let now = self.state.clock.performance_count();
                let mut tp = self.state.threadpool().lock().expect("threadpool state");
                tp.finish_invocation(next, now);
                continue;
            };
            {
                let mut tp = self.state.threadpool().lock().expect("threadpool state");
                tp.start_cleanup_activity(next.cleanup_group);
            }
            let args = invocation_args(instance, next);
            let (io_stack, io_stack_len) = io_stack(next);
            self.io_stack = io_stack;
            self.io_stack_len = io_stack_len;
            self.active = Some((next, instance));
            return Ok(CallbackStep::Call {
                entry: next.callback,
                args,
            });
        }
    }
}

fn start_work_wait(
    state: &Arc<ServicesState>,
    work: u64,
    cancel: bool,
) -> Result<CallbackStart, ExitReason> {
    if work == 0 {
        return Ok(CallbackStart::Return(0));
    }
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !tp.works.contains_key(&work) {
        return Ok(CallbackStart::Return(0));
    }
    if cancel {
        tp.cancel_work_pending(work);
    }
    let Some(next) = tp.pop_work(work).map(work_invocation) else {
        return Ok(CallbackStart::Return(0));
    };
    drop(tp);
    start_invocation(state, Drain::Work(work), next)
}

fn start_timer_wait(
    state: &Arc<ServicesState>,
    timer: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    enum Action {
        Return,
        Pop(Invocation),
        Block { deadline: Option<u64> },
    }

    if timer == 0 {
        return Ok(CallbackStart::Return(0));
    }
    loop {
        let now = state.clock.performance_count();
        let mut cancelled = false;
        let action = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            if !tp.timers.contains_key(&timer) {
                Action::Return
            } else if cancel {
                tp.cancel_timer_pending(timer);
                cancelled = true;
                Action::Return
            } else if let Some(next) = tp.pop_timer(timer, now).map(timer_invocation) {
                Action::Pop(next)
            } else {
                match tp.timers.get(&timer) {
                    Some(timer_state) if timer_state.pending > 0 || timer_state.running > 0 => {
                        Action::Block {
                            deadline: (timer_state.pending > 0)
                                .then(|| timer_state.due.unwrap_or(now).max(now)),
                        }
                    }
                    _ => Action::Return,
                }
            }
        };
        match action {
            Action::Return => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
                if cancelled {
                    state.hooks.signal();
                }
                return Ok(CallbackStart::Return(0));
            }
            Action::Pop(next) => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
                return start_invocation(state, Drain::Timer(timer), next);
            }
            Action::Block { deadline } => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(
                        teb,
                        super::threads::Pending::Threadpool {
                            deadline,
                            target: Some((TP_WAIT_TARGET_TIMER, timer)),
                        },
                    );
                let recheck_now = state.clock.performance_count();
                let still_blocked = {
                    let tp = state.threadpool().lock().expect("threadpool state");
                    tp.timers.get(&timer).is_some_and(|timer_state| {
                        let current_deadline = (timer_state.pending > 0)
                            .then(|| timer_state.due.unwrap_or(recheck_now).max(recheck_now));
                        (timer_state.pending > 0 || timer_state.running > 0)
                            && current_deadline == deadline
                            && !(timer_state.pending > 0
                                && timer_state.due.is_some_and(|due| due <= recheck_now))
                    })
                };
                if still_blocked {
                    return Err(ExitReason::GuestBlocked);
                }
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
            }
        }
    }
}

/// Non-consuming readiness of one wait-object drain. This mirrors the
/// zero-time object probe and timeout branch of `pop_wait_ready`; mutation to
/// a different timeout is also progress because the drain must reevaluate the
/// object it is draining.
fn wait_object_drain_ready(
    tp: &ThreadpoolState,
    state: &ServicesState,
    teb: u64,
    target: u64,
    expected_deadline: Option<u64>,
    now: u64,
) -> bool {
    let Some(wait) = tp.waits.get(&target) else {
        return true;
    };
    if wait.pending == 0 || wait.timeout_deadline != expected_deadline {
        return true;
    }
    let Some(handle) = wait.wait_handle else {
        return true;
    };
    let Some(ready) = super::events::peek_wait_handle_ready(state, teb, handle) else {
        return false;
    };
    ready
        || wait
            .timeout_deadline
            .is_some_and(|deadline| deadline <= now)
}

pub(super) fn wait_ready(
    state: &ServicesState,
    teb: u64,
    target: Option<(u8, u64)>,
    deadline: Option<u64>,
) -> bool {
    let now = state.clock.performance_count();
    let tp = state.threadpool().lock().expect("threadpool state");
    match target {
        Some((TP_WAIT_TARGET_TIMER, timer)) => tp.timers.get(&timer).is_none_or(|timer| {
            let current_deadline = (timer.pending > 0).then(|| timer.due.unwrap_or(now).max(now));
            (timer.pending > 0 && timer.due.is_some_and(|due| due <= now))
                || (timer.pending == 0 && timer.running == 0)
                || current_deadline != deadline
        }),
        Some((TP_WAIT_TARGET_IO, io)) => tp
            .ios
            .get(&io)
            .is_none_or(|io| io.pending > 0 || io.running == 0),
        Some((TP_WAIT_TARGET_WAIT, wait)) => {
            wait_object_drain_ready(&tp, state, teb, wait, deadline, now)
        }
        Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)) => {
            cleanup_group_close_ready(&tp, state, teb, group, now)
        }
        Some((kind, object))
            if matches!(
                kind,
                TP_WAIT_TARGET_LEGACY_QUEUE | TP_WAIT_TARGET_LEGACY_TIMER
            ) =>
        {
            legacy_delete_ready(&tp, (kind, object), now)
        }
        _ => true,
    }
}

fn start_io_wait(
    state: &Arc<ServicesState>,
    io: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    enum Action {
        Return,
        Pop(Invocation),
        Block,
    }

    if io == 0 {
        return Ok(CallbackStart::Return(0));
    }
    loop {
        let mut cancelled = false;
        let action = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            if !tp.ios.contains_key(&io) {
                Action::Return
            } else if cancel {
                tp.cancel_io_pending(io);
                cancelled = true;
                Action::Return
            } else if let Some(next) = tp.pop_io(io) {
                Action::Pop(next)
            } else if tp.ios.get(&io).is_some_and(|io| io.running > 0) {
                Action::Block
            } else {
                Action::Return
            }
        };
        match action {
            Action::Return => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
                if cancelled {
                    state.hooks.signal();
                }
                return Ok(CallbackStart::Return(0));
            }
            Action::Pop(next) => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
                return start_invocation(state, Drain::Io(io), next);
            }
            Action::Block => {
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(
                        teb,
                        super::threads::Pending::Threadpool {
                            deadline: None,
                            target: Some((TP_WAIT_TARGET_IO, io)),
                        },
                    );
                let still_blocked = {
                    let tp = state.threadpool().lock().expect("threadpool state");
                    tp.ios
                        .get(&io)
                        .is_some_and(|io| io.pending == 0 && io.running > 0)
                };
                if still_blocked {
                    return Err(ExitReason::GuestBlocked);
                }
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
            }
        }
    }
}

fn start_wait_wait(
    state: &Arc<ServicesState>,
    wait: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    if wait == 0 {
        return Ok(CallbackStart::Return(0));
    }
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !tp.waits.contains_key(&wait) {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return Ok(CallbackStart::Return(0));
    }
    if cancel {
        tp.cancel_wait_pending(wait);
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        state.hooks.signal();
        return Ok(CallbackStart::Return(0));
    }
    let now = state.clock.performance_count();
    if let Some(next) = tp
        .pop_wait_ready(wait, state, teb, now)
        .map(wait_invocation)
    {
        drop(tp);
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return start_invocation(state, Drain::Wait(wait), next);
    }
    let deadline = tp.wait_deadline(wait, now);
    let has_pending = tp.waits.get(&wait).is_some_and(|w| w.pending > 0);
    drop(tp);
    if has_pending {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .insert(
                teb,
                super::threads::Pending::Threadpool {
                    deadline,
                    target: Some((TP_WAIT_TARGET_WAIT, wait)),
                },
            );
        let recheck_now = state.clock.performance_count();
        let still_blocked = {
            let tp = state.threadpool().lock().expect("threadpool state");
            !wait_object_drain_ready(&tp, state, teb, wait, deadline, recheck_now)
        };
        if still_blocked {
            return Err(ExitReason::GuestBlocked);
        }
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return start_wait_wait(state, wait, cancel, teb);
    }
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    Ok(CallbackStart::Return(0))
}

/// Inject one globally ready threadpool callback at a scheduler service/yield
/// boundary. The registry helper restores the complete pre-injection CPU state
/// when the chain finishes, so a blocked wait resumes as a retry rather than
/// being completed early.
pub(crate) fn inject_ready(
    state: &Arc<ServicesState>,
    registry: &ImportRegistry,
    cpu: &mut CpuState,
    memory: &mut GuestMemory,
) -> Result<bool, ExitReason> {
    let Some(next) = pop_drain(state, Drain::Any, cpu.gs_base) else {
        return Ok(false);
    };
    match start_invocation(state, Drain::Any, next)? {
        CallbackStart::Return(_) => Ok(false),
        CallbackStart::Call { task, entry, args } => {
            registry.inject_task_callback(cpu, memory, task, entry, args)?;
            Ok(true)
        }
    }
}

struct CleanupTask {
    state: Arc<ServicesState>,
    group: u64,
    calls: VecDeque<(u64, u64)>,
    cleanup_context: u64,
}

impl CallbackTask for CleanupTask {
    fn resume(
        &mut self,
        _result: u64,
        _teb: u64,
        _memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let Some((callback, object_context)) = self.calls.pop_front() else {
            let mut tp = self.state.threadpool().lock().expect("threadpool state");
            tp.release_cleanup_group(self.group);
            return Ok(CallbackStep::Return(0));
        };
        Ok(CallbackStep::Call {
            entry: callback,
            args: [object_context, self.cleanup_context, 0, 0],
        })
    }
}

/// Exact timed retry belonging specifically to one cleanup group. Already
/// pumpable work retries at the current tick; future timer and wait-timeout
/// work uses its own deadline. Running-only work has no deadline and relies on
/// the exact completion signal rather than a fixed polling interval.
fn cleanup_group_close_deadline(
    tp: &ThreadpoolState,
    state: &ServicesState,
    teb: u64,
    group: u64,
    now: u64,
) -> Option<u64> {
    if cleanup_group_pumpable(tp, state, teb, group, now) {
        return Some(now);
    }
    let timer = tp
        .timers
        .values()
        .filter(|timer| timer.environment.cleanup_group == group && timer.pending > 0)
        .filter_map(|timer| timer.due)
        .min();
    let wait = tp
        .waits
        .values()
        .filter(|wait| wait.environment.cleanup_group == group && wait.pending > 0)
        .filter_map(|wait| wait.timeout_deadline)
        .min();
    timer.into_iter().chain(wait).min()
}

fn block_cleanup_group_close(
    state: &Arc<ServicesState>,
    group: u64,
    teb: u64,
) -> Result<bool, ExitReason> {
    let now = state.clock.performance_count();
    let deadline = {
        let tp = state.threadpool().lock().expect("threadpool state");
        cleanup_group_close_deadline(&tp, state, teb, group, now)
    };
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .insert(
            teb,
            super::threads::Pending::Threadpool {
                deadline,
                target: Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            },
        );
    let recheck_now = state.clock.performance_count();
    let (settled, pumpable) = {
        let tp = state.threadpool().lock().expect("threadpool state");
        (
            cleanup_group_close_settled(&tp, group),
            cleanup_group_pumpable(&tp, state, teb, group, recheck_now),
        )
    };
    if settled {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return Ok(true);
    }
    if pumpable {
        let mut table = state.threads.lock().expect("guest thread table");
        if let Some(super::threads::Pending::Threadpool { deadline, .. }) =
            table.waits.get_mut(&teb)
            && deadline.is_none_or(|deadline| deadline > recheck_now)
        {
            *deadline = Some(recheck_now);
        }
    }
    Err(ExitReason::GuestBlocked)
}

enum CloseMembersAction {
    Complete,
    Block,
    CancelCallbacks(VecDeque<(u64, u64)>),
}

fn start_close_cleanup_group_members(
    state: &Arc<ServicesState>,
    group: u64,
    cancel: bool,
    cleanup_context: u64,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    if group == 0 {
        return Ok(CallbackStart::Return(0));
    }
    // This service is retried with RIP still on its trampoline. Consume the
    // previous wait registration before deciding whether the group is now idle.
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    let action = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if !tp.cleanup_groups.contains_key(&group) {
            CloseMembersAction::Complete
        } else {
            if let Some(group_state) = tp.cleanup_groups.get_mut(&group) {
                group_state.closing = true;
            }
            if !tp.cleanup_cancellations.contains_key(&group) {
                let calls = tp.cleanup_member_callbacks(group, cancel);
                if cancel {
                    tp.cancel_cleanup_group(group);
                }
                tp.cleanup_cancellations.insert(group, calls.into());
            }
            if cleanup_group_busy(&tp, group) {
                CloseMembersAction::Block
            } else {
                let calls = tp.cleanup_cancellations.remove(&group).unwrap_or_default();
                if calls.is_empty() {
                    tp.release_cleanup_group(group);
                    CloseMembersAction::Complete
                } else {
                    CloseMembersAction::CancelCallbacks(calls)
                }
            }
        }
    };
    match action {
        CloseMembersAction::Complete => Ok(CallbackStart::Return(0)),
        CloseMembersAction::Block => {
            block_cleanup_group_close(state, group, teb)?;
            start_close_cleanup_group_members(state, group, cancel, cleanup_context, teb)
        }
        CloseMembersAction::CancelCallbacks(mut calls) => {
            let Some((callback, object_context)) = calls.pop_front() else {
                return Ok(CallbackStart::Return(0));
            };
            Ok(CallbackStart::Call {
                task: Box::new(CleanupTask {
                    state: Arc::clone(state),
                    group,
                    calls,
                    cleanup_context,
                }),
                entry: callback,
                args: [object_context, cleanup_context, 0, 0],
            })
        }
    }
}

// Typed-service entry points. These functions carry the same implementation
// whether the generated kernel32 adapters or the MSVCP forwarding services
// call them; keeping them here prevents two divergent object models.
pub(crate) fn create_work_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<u64, ExitReason> {
    if callback == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let environment = match read_environment(memory, pcbe)? {
        Ok(environment) => environment,
        Err(code) => return state.fail(teb, code, 0),
    };
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !validate_environment(&tp, &environment) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(id) = tp.create_work(callback, context, environment) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn submit_work_service(
    state: &ServicesState,
    teb: u64,
    work: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if work == 0 || !tp.submit_work(work, 1) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    Ok(())
}

pub(crate) fn close_work_service(
    state: &ServicesState,
    teb: u64,
    work: u64,
) -> Result<(), ExitReason> {
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if work != 0 && tp.works.contains_key(&work) {
            tp.close_work(work);
            true
        } else {
            false
        }
    };
    if !valid {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    state.hooks.signal();
    Ok(())
}

pub(crate) fn create_timer_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<u64, ExitReason> {
    if callback == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let environment = match read_environment(memory, pcbe)? {
        Ok(environment) => environment,
        Err(code) => return state.fail(teb, code, 0),
    };
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !validate_environment(&tp, &environment) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(id) = tp.create_timer(callback, context, environment) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn set_timer_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    timer: u64,
    due_filetime: u64,
    period_ms: u32,
) -> Result<(), ExitReason> {
    if timer == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
    let due = read_filetime_due(state, memory, due_filetime)?;
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.set_timer(timer, due, period_ms).is_some()
    };
    if !valid {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
    state.hooks.signal();
    Ok(())
}

pub(crate) fn set_timer_ex_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    timer: u64,
    due_filetime: u64,
    period_ms: u32,
) -> Result<bool, ExitReason> {
    if timer == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let due = read_filetime_due(state, memory, due_filetime)?;
    let cancelled = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.set_timer(timer, due, period_ms)
    };
    let Some(cancelled) = cancelled else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    state.hooks.signal();
    Ok(cancelled)
}

pub(crate) fn close_timer_service(
    state: &ServicesState,
    teb: u64,
    timer: u64,
) -> Result<(), ExitReason> {
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if timer != 0 && tp.timers.contains_key(&timer) {
            tp.close_timer(timer);
            true
        } else {
            false
        }
    };
    if !valid {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    state.hooks.signal();
    Ok(())
}

pub(crate) fn is_timer_set_service(
    state: &ServicesState,
    teb: u64,
    timer: u64,
) -> Result<bool, ExitReason> {
    let tp = state.threadpool().lock().expect("threadpool state");
    if timer == 0 || !tp.timers.contains_key(&timer) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    Ok(tp
        .timers
        .get(&timer)
        .is_some_and(|timer| timer.due.is_some()))
}

pub(crate) fn create_wait_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<u64, ExitReason> {
    if callback == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let environment = match read_environment(memory, pcbe)? {
        Ok(environment) => environment,
        Err(code) => return state.fail(teb, code, 0),
    };
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !validate_environment(&tp, &environment) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(id) = tp.create_wait(callback, context, environment) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn set_wait_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    wait: u64,
    handle: u64,
    timeout_filetime: u64,
) -> Result<(), ExitReason> {
    if wait == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
    let deadline = read_filetime_due(state, memory, timeout_filetime)?;
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.set_wait(wait, handle, deadline).is_some()
    };
    if !valid {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
    state.hooks.signal();
    Ok(())
}

pub(crate) fn set_wait_ex_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    wait: u64,
    handle: u64,
    timeout_filetime: u64,
    reserved: u64,
) -> Result<bool, ExitReason> {
    if wait == 0 || reserved != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let deadline = read_filetime_due(state, memory, timeout_filetime)?;
    let cancelled = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.set_wait(wait, handle, deadline)
    };
    let Some(cancelled) = cancelled else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    state.hooks.signal();
    Ok(cancelled)
}

pub(crate) fn close_wait_service(
    state: &ServicesState,
    teb: u64,
    wait: u64,
) -> Result<(), ExitReason> {
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if wait != 0 && tp.waits.contains_key(&wait) {
            tp.close_wait(wait);
            true
        } else {
            false
        }
    };
    if !valid {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    state.hooks.signal();
    Ok(())
}

const WT_EXECUTE_ONLY_ONCE: u32 = 0x0000_0008;
const WT_SUPPORTED_LOW_FLAGS: u32 = 0x0000_01b9;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;

enum DeleteCompletion {
    None,
    Wait,
    Event(super::events::GuestEvent),
}

fn delete_completion(
    state: &ServicesState,
    event: u64,
) -> Result<Result<DeleteCompletion, u32>, ExitReason> {
    if event == 0 {
        return Ok(Ok(DeleteCompletion::None));
    }
    if event == INVALID_HANDLE_VALUE {
        return Ok(Ok(DeleteCompletion::Wait));
    }
    match super::events::resolve_event_handle(state, event) {
        Ok(event) if event.can_modify() => Ok(Ok(DeleteCompletion::Event(event))),
        Ok(_) => Ok(Err(ERROR_ACCESS_DENIED)),
        Err(error) => Ok(Err(error)),
    }
}

fn clear_legacy_poll(state: &ServicesState, teb: u64) {
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
}

/// A remaining pending legacy timer entry is outstanding work: deletion
/// cancels future entries before publishing the wait. Treating it as ready is
/// what lets the waiter reach the cooperative boundary that pumps that matured
/// callback. Running work is not ready until completion publishes its edge.
fn legacy_timer_delete_ready(tp: &ThreadpoolState, target: u64, now: u64) -> bool {
    let Some(timer) = tp.legacy_timers.get(&target) else {
        return true;
    };
    timer.deletion_complete
        || (timer.running == 0 && timer.pending == 0)
        || (timer.pending > 0 && timer.due.is_some_and(|due| due <= now))
}

fn legacy_queue_delete_ready(tp: &ThreadpoolState, target: u64, now: u64) -> bool {
    let Some(queue) = tp.legacy_queues.get(&target) else {
        return true;
    };
    queue.deletion_complete
        || !tp.legacy_queue_busy(target)
        || tp.legacy_timers.values().any(|timer| {
            timer.queue == target && timer.pending > 0 && timer.due.is_some_and(|due| due <= now)
        })
}

fn legacy_delete_ready(tp: &ThreadpoolState, target: (u8, u64), now: u64) -> bool {
    match target {
        (TP_WAIT_TARGET_LEGACY_QUEUE, queue) => legacy_queue_delete_ready(tp, queue, now),
        (TP_WAIT_TARGET_LEGACY_TIMER, timer) => legacy_timer_delete_ready(tp, timer, now),
        _ => true,
    }
}

/// Completion state that lets the deletion service itself make progress.
/// Unlike pumpable matured work, this is the only state safe to retry
/// synchronously after publication.
fn legacy_delete_settled(tp: &ThreadpoolState, target: (u8, u64)) -> bool {
    match target {
        (TP_WAIT_TARGET_LEGACY_QUEUE, queue) => {
            !tp.legacy_queues.contains_key(&queue) || !tp.legacy_queue_busy(queue)
        }
        (TP_WAIT_TARGET_LEGACY_TIMER, timer) => tp.legacy_timers.get(&timer).is_none_or(|timer| {
            timer.deletion_complete || (timer.running == 0 && timer.pending == 0)
        }),
        _ => true,
    }
}

fn legacy_delete_deadline(tp: &ThreadpoolState, target: (u8, u64)) -> Option<u64> {
    match target {
        (TP_WAIT_TARGET_LEGACY_QUEUE, queue) => tp
            .legacy_timers
            .values()
            .filter(|timer| timer.queue == queue && timer.pending > 0)
            .filter_map(|timer| timer.due)
            .min(),
        (TP_WAIT_TARGET_LEGACY_TIMER, timer) => tp
            .legacy_timers
            .get(&timer)
            .filter(|timer| timer.pending > 0)
            .and_then(|timer| timer.due),
        _ => None,
    }
}

/// Publish a legacy deletion wait. The deadline is the retained outstanding
/// callback's own due time, not a fixed one-millisecond poll; running-only
/// waits have no deadline and rely on the exact completion signal.
fn block_legacy_poll(
    state: &ServicesState,
    teb: u64,
    target: (u8, u64),
) -> Result<bool, ExitReason> {
    let deadline = {
        let tp = state.threadpool().lock().expect("threadpool state");
        legacy_delete_deadline(&tp, target)
    };
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .insert(
            teb,
            super::threads::Pending::Threadpool {
                deadline,
                target: Some(target),
            },
        );
    let settled = {
        let tp = state.threadpool().lock().expect("threadpool state");
        legacy_delete_settled(&tp, target)
    };
    if !settled {
        return Err(ExitReason::GuestBlocked);
    }
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    Ok(true)
}

pub(crate) fn create_timer_queue_service(
    state: &ServicesState,
    teb: u64,
) -> Result<u64, ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(queue) = tp.create_legacy_queue() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(queue)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_timer_queue_timer_service(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    out_timer: u64,
    queue: u64,
    callback: u64,
    parameter: u64,
    due_ms: u32,
    period_ms: u32,
    flags: u32,
) -> Result<bool, ExitReason> {
    if out_timer == 0 || memory.check_write(out_timer, 8).is_err() {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    if callback == 0
        || (flags & 0xffff) & !WT_SUPPORTED_LOW_FLAGS != 0
        || (flags & WT_EXECUTE_ONLY_ONCE != 0 && period_ms != 0)
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let now = state.clock.performance_count();
    let due = now.saturating_add(u64::from(due_ms).saturating_mul(TICKS_PER_MILLI));
    let id = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if !tp.legacy_queue_valid(queue) {
            return state.fail(teb, ERROR_INVALID_HANDLE, false);
        }
        tp.create_legacy_timer(queue, callback, parameter, due, period_ms)
    };
    let Some(id) = id else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, false);
    };
    if let Err(error) = memory.write_u64(out_timer, id) {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.cancel_legacy_timer(id);
        return Err(ExitReason::MemoryFault(error));
    }
    state.hooks.signal();
    Ok(true)
}

pub(crate) fn change_timer_queue_timer_service(
    state: &ServicesState,
    teb: u64,
    queue: u64,
    timer: u64,
    due_ms: u32,
    period_ms: u32,
) -> Result<bool, ExitReason> {
    if timer == 0 {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    let now = state.clock.performance_count();
    let due = now.saturating_add(u64::from(due_ms).saturating_mul(TICKS_PER_MILLI));
    let changed = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if !tp.legacy_queue_valid(queue) {
            return state.fail(teb, ERROR_INVALID_HANDLE, false);
        }
        let valid = tp
            .legacy_timers
            .get(&timer)
            .is_some_and(|timer| timer.queue == queue);
        if !valid {
            return state.fail(teb, ERROR_INVALID_HANDLE, false);
        }
        tp.change_legacy_timer(timer, due, period_ms)
    };
    if changed.is_none() {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    state.hooks.signal();
    // `false` here denotes only the documented already-expired one-shot
    // no-op inside `change_legacy_timer`; the Win32 call itself succeeds.
    Ok(true)
}

pub(crate) fn delete_timer_queue_ex_service(
    state: &ServicesState,
    teb: u64,
    queue: u64,
    event: u64,
) -> Result<bool, ExitReason> {
    if queue == 0 {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    let completion = match delete_completion(state, event)? {
        Ok(completion) => completion,
        Err(error) => return state.fail(teb, error, false),
    };
    clear_legacy_poll(state, teb);
    enum Action {
        Success,
        Block,
        Signal(super::events::GuestEvent),
    }
    let action = {
        let now = state.clock.performance_count();
        let mut tp = state.threadpool().lock().expect("threadpool state");
        let Some(queue_state) = tp.legacy_queues.get_mut(&queue) else {
            return state.fail(teb, ERROR_INVALID_HANDLE, false);
        };
        if !queue_state.deleting {
            queue_state.deleting = true;
            queue_state.deletion_complete = false;
            queue_state.completion = None;
            tp.cancel_legacy_queue_timers(queue, now);
        }
        let busy = tp.legacy_queue_busy(queue);
        match completion {
            DeleteCompletion::None => {
                tp.legacy_queues.remove(&queue);
                Action::Success
            }
            DeleteCompletion::Event(event) => {
                if busy {
                    if let Some(queue_state) = tp.legacy_queues.get_mut(&queue) {
                        queue_state.completion = Some(event);
                    }
                    Action::Success
                } else {
                    tp.legacy_queues.remove(&queue);
                    Action::Signal(event)
                }
            }
            DeleteCompletion::Wait => {
                if busy
                    && !tp
                        .legacy_queues
                        .get(&queue)
                        .is_some_and(|queue| queue.deletion_complete)
                {
                    Action::Block
                } else {
                    tp.legacy_queues.remove(&queue);
                    Action::Success
                }
            }
        }
    };
    match action {
        Action::Success => Ok(true),
        Action::Block => {
            block_legacy_poll(state, teb, (TP_WAIT_TARGET_LEGACY_QUEUE, queue))?;
            delete_timer_queue_ex_service(state, teb, queue, event)
        }
        Action::Signal(event) => {
            event.signal(&state.hooks);
            Ok(true)
        }
    }
}

pub(crate) fn delete_timer_queue_service(
    state: &ServicesState,
    teb: u64,
    queue: u64,
) -> Result<bool, ExitReason> {
    delete_timer_queue_ex_service(state, teb, queue, 0)
}

pub(crate) fn delete_timer_queue_timer_service(
    state: &ServicesState,
    teb: u64,
    queue: u64,
    timer: u64,
    event: u64,
) -> Result<bool, ExitReason> {
    if timer == 0 {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    let completion = match delete_completion(state, event)? {
        Ok(completion) => completion,
        Err(error) => return state.fail(teb, error, false),
    };
    clear_legacy_poll(state, teb);
    enum Action {
        Success,
        IoPending,
        Block,
        Signal(super::events::GuestEvent),
    }
    let action = {
        let now = state.clock.performance_count();
        let mut tp = state.threadpool().lock().expect("threadpool state");
        let valid = tp
            .legacy_timers
            .get(&timer)
            .is_some_and(|object| object.queue == queue);
        if !valid {
            return state.fail(teb, ERROR_INVALID_HANDLE, false);
        }

        let already_closed = tp
            .legacy_timers
            .get(&timer)
            .is_some_and(|object| object.closed);
        let running = tp
            .legacy_timers
            .get(&timer)
            .is_some_and(|object| object.running > 0);
        // A matured timer whose callback has not yet been selected is already
        // an outstanding callback in the legacy contract. Deletion prevents
        // re-arming but does not erase that callback. A future pending timer
        // is cancelled outright.
        let expired_pending = tp
            .legacy_timers
            .get(&timer)
            .is_some_and(|object| object.pending > 0 && object.due.is_some_and(|due| due <= now));
        let outstanding = running || expired_pending;
        if !already_closed {
            // Capacity is bounded before deletion becomes irreversible.
            if matches!(completion, DeleteCompletion::Event(_))
                && outstanding
                && tp
                    .legacy_timers
                    .get(&timer)
                    .is_some_and(|object| object.completion_events.len() >= MAX_FINALIZERS)
            {
                return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, false);
            }
            if let Some(object) = tp.legacy_timers.get_mut(&timer) {
                object.closed = true;
                if !expired_pending {
                    object.pending = 0;
                    object.due = None;
                }
            }
            if !expired_pending {
                tp.legacy_timer_queue.retain(|queued| *queued != timer);
            }
        }

        match completion {
            DeleteCompletion::None => {
                if !outstanding {
                    tp.legacy_timers.remove(&timer);
                    Action::Success
                } else {
                    // The deletion itself is irrevocable, but Win32 reports
                    // ERROR_IO_PENDING when callbacks are still outstanding
                    // and the caller supplied no completion notification.
                    Action::IoPending
                }
            }
            DeleteCompletion::Event(event) => {
                if outstanding {
                    if let Some(object) = tp.legacy_timers.get_mut(&timer) {
                        object.completion_events.push(event);
                    }
                    Action::Success
                } else {
                    tp.legacy_timers.remove(&timer);
                    Action::Signal(event)
                }
            }
            DeleteCompletion::Wait => {
                let complete = tp
                    .legacy_timers
                    .get(&timer)
                    .is_some_and(|object| object.deletion_complete);
                if complete || !outstanding {
                    tp.legacy_timers.remove(&timer);
                    Action::Success
                } else {
                    if let Some(object) = tp.legacy_timers.get_mut(&timer) {
                        object.deletion_wait = true;
                        object.deletion_complete = false;
                    }
                    Action::Block
                }
            }
        }
    };
    match action {
        Action::Success => Ok(true),
        Action::IoPending => state.fail(teb, super::async_io::ERROR_IO_PENDING, false),
        Action::Block => {
            block_legacy_poll(state, teb, (TP_WAIT_TARGET_LEGACY_TIMER, timer))?;
            delete_timer_queue_timer_service(state, teb, queue, timer, event)
        }
        Action::Signal(event) => {
            event.signal(&state.hooks);
            Ok(true)
        }
    }
}

fn valid_io_handle(state: &ServicesState, handle: u64) -> bool {
    let object_valid = {
        let objects = state.objects.lock().expect("guest object state");
        match objects.owned_handle(handle, state.process_id) {
            Some(super::GuestObject::NamedPipe(endpoint)) => endpoint.overlapped(),
            _ => false,
        }
    };
    object_valid || state.winsock().is_overlapped_socket(handle)
}

pub(crate) fn create_io_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    file: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<u64, ExitReason> {
    if callback == 0 || !valid_io_handle(state, file) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let environment = match read_environment(memory, pcbe)? {
        Ok(environment) => environment,
        Err(code) => return state.fail(teb, code, 0),
    };
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !validate_environment(&tp, &environment) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(id) = tp.create_io(file, callback, context, environment) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn start_io_service(state: &ServicesState, teb: u64, io: u64) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if io == 0 || !tp.start_io(io) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    Ok(())
}

pub(crate) fn cancel_io_service(
    state: &ServicesState,
    teb: u64,
    io: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if io == 0 || !tp.ios.contains_key(&io) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    } else {
        // Cancelling more start notifications than are outstanding is a
        // no-op, matching the void API's ownership-oriented contract.
        let _ = tp.cancel_io_start(io);
    }
    Ok(())
}

pub(crate) fn close_io_service(state: &ServicesState, teb: u64, io: u64) -> Result<(), ExitReason> {
    let valid = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        if io != 0 && tp.ios.contains_key(&io) {
            tp.close_io(io);
            true
        } else {
            false
        }
    };
    if !valid {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    state.hooks.signal();
    Ok(())
}

pub(crate) fn create_pool_service(
    state: &ServicesState,
    teb: u64,
    reserved: u64,
) -> Result<u64, ExitReason> {
    if reserved != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(id) = tp.create_pool() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn close_pool_service(state: &ServicesState, pool: u64) {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if let Some(pool) = tp.pools.get_mut(&pool) {
        pool.closed = true;
    }
}

pub(crate) fn set_pool_maximum_service(
    state: &ServicesState,
    teb: u64,
    pool: u64,
    maximum: u32,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let valid = maximum != 0
        && tp
            .pools
            .get(&pool)
            .is_some_and(|pool| !pool.closed && (pool.minimum == 0 || maximum >= pool.minimum));
    if valid && let Some(pool) = tp.pools.get_mut(&pool) {
        pool.maximum = maximum;
    } else {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    Ok(())
}

pub(crate) fn set_pool_minimum_service(
    state: &ServicesState,
    teb: u64,
    pool: u64,
    minimum: u32,
) -> Result<bool, ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let valid = minimum != 0
        && tp
            .pools
            .get(&pool)
            .is_some_and(|pool| !pool.closed && minimum <= pool.maximum);
    if valid && let Some(pool) = tp.pools.get_mut(&pool) {
        pool.minimum = minimum;
        return Ok(true);
    }
    state.fail(teb, ERROR_INVALID_PARAMETER, false)
}

pub(crate) fn create_cleanup_group_service(
    state: &ServicesState,
    teb: u64,
) -> Result<u64, ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(id) = tp.create_cleanup_group() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    Ok(id)
}

pub(crate) fn close_cleanup_group_service(state: &ServicesState, group: u64) {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if let Some(group) = tp.cleanup_groups.get_mut(&group) {
        group.closed = true;
    }
}

pub(crate) fn try_submit_callback_service(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<bool, ExitReason> {
    if callback == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let environment = match read_environment(memory, pcbe)? {
        Ok(environment) => environment,
        Err(code) => return state.fail(teb, code, false),
    };
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !validate_environment(&tp, &environment) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    if !tp.queue_simple(callback, context, environment) {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, false);
    }
    Ok(true)
}

pub(crate) fn add_instance_finalizer_service(
    state: &ServicesState,
    teb: u64,
    instance: u64,
    finalizer: Finalizer,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let valid_argument = match finalizer {
        Finalizer::Semaphore(_, count) => count != 0 && count <= i32::MAX as u32,
        Finalizer::Event(handle)
        | Finalizer::Mutex(handle)
        | Finalizer::CriticalSection(handle)
        | Finalizer::Library(handle) => handle != 0,
    };
    let Some(instance) = tp.instances.get_mut(&instance) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    };
    if !instance.active || !valid_argument || instance.finalizers.len() >= MAX_FINALIZERS {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
    instance.finalizers.push(finalizer);
    Ok(())
}

pub(crate) fn callback_may_run_long_service(
    state: &ServicesState,
    teb: u64,
    instance: u64,
) -> Result<bool, ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(instance) = tp.instances.get_mut(&instance) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    if !instance.active {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    instance.may_run_long = true;
    Ok(true)
}

pub(crate) fn disassociate_current_thread_service(
    state: &ServicesState,
    teb: u64,
    instance: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if let Some(instance) = tp.instances.get_mut(&instance)
        && instance.active
    {
        instance.disassociated = true;
    } else {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    Ok(())
}

/// `__std_create_threadpool_work`: exact forwarding to the Win32 work-object
/// state. The callback environment is accepted and ignored under Xenora's
/// existing partial scheduler model.
pub(super) fn std_create_threadpool_work(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    callback: u64,
    context: u64,
    pcbe: u64,
) -> Result<u64, ExitReason> {
    create_work_service(state, memory, teb, callback, context, pcbe)
}

/// `__std_submit_threadpool_work`: queue one callback through the shared
/// work-object state.
pub(super) fn std_submit_threadpool_work(
    state: &ServicesState,
    teb: u64,
    work: u64,
) -> Result<(), ExitReason> {
    submit_work_service(state, teb, work)
}

/// `__std_bulk_submit_threadpool_work`: queue a guest-sized submission count
/// as one counted queue node. Overflow refuses the whole bulk operation before
/// any queued work changes.
pub(super) fn std_bulk_submit_threadpool_work(
    state: &ServicesState,
    teb: u64,
    work: u64,
    count: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if work == 0 || !tp.submit_work(work, count) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    }
    Ok(())
}

/// `__std_close_threadpool_work`: close through the shared work-object state.
pub(super) fn std_close_threadpool_work(
    state: &ServicesState,
    teb: u64,
    work: u64,
) -> Result<(), ExitReason> {
    close_work_service(state, teb, work)
}

/// `__std_wait_for_threadpool_work_callbacks`: enter the same callback drain
/// used by the Win32 service.
pub(super) fn std_wait_for_threadpool_work_callbacks(
    state: &Arc<ServicesState>,
    work: u64,
    cancel: bool,
) -> Result<CallbackStart, ExitReason> {
    start_work_wait(state, work, cancel)
}

pub(crate) fn start_work_wait_typed(
    state: &Arc<ServicesState>,
    work: u64,
    cancel: bool,
) -> Result<CallbackStart, ExitReason> {
    start_work_wait(state, work, cancel)
}

pub(crate) fn start_timer_wait_typed(
    state: &Arc<ServicesState>,
    timer: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    start_timer_wait(state, timer, cancel, teb)
}

pub(crate) fn start_io_wait_typed(
    state: &Arc<ServicesState>,
    io: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    start_io_wait(state, io, cancel, teb)
}

pub(crate) fn start_wait_wait_typed(
    state: &Arc<ServicesState>,
    wait: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    start_wait_wait(state, wait, cancel, teb)
}

pub(crate) fn start_close_cleanup_group_members_typed(
    state: &Arc<ServicesState>,
    group: u64,
    cancel: bool,
    cleanup_context: u64,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    start_close_cleanup_group_members(state, group, cancel, cleanup_context, teb)
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    tp.module_catalog = registry.module_catalog.clone();
    tp.trampolines = registry.dynamic_trampolines();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::MockClock;

    fn test_state() -> ServicesState {
        ServicesState::new(Arc::new(MockClock::new(0)))
    }

    fn running_legacy_timer(state: &ServicesState, queue: u64) -> u64 {
        let id = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_timer(queue, 0x1000, 0x2000, 0, 0)
                .expect("legacy timer capacity")
        };
        let invocation = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.pop_first_legacy_timer(0).expect("due legacy timer")
        };
        assert_eq!(invocation.kind, InvocationKind::LegacyTimer);
        assert_eq!(invocation.object, id);
        id
    }

    fn finish_legacy_timer(state: &ServicesState, id: u64) {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.finish_legacy_timer(id, 0);
    }

    fn cleanup_test_state() -> (Arc<ServicesState>, Arc<MockClock>) {
        let clock = Arc::new(MockClock::new(0));
        let state = Arc::new(ServicesState::new(clock.clone()));
        (state, clock)
    }

    fn cleanup_environment(group: u64) -> Environment {
        Environment {
            cleanup_group: group,
            ..Environment::default()
        }
    }

    #[test]
    fn wait_wait_target_tracks_object_readiness_timeout_and_mutation() {
        let state = test_state();
        let event = super::super::events::create_runtime_event(&state, 7).unwrap();
        let wait = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let wait = tp
                .create_wait(0x1000, 0x2000, Environment::default())
                .expect("wait capacity");
            tp.set_wait(wait, event, None).unwrap();
            wait
        };
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            None
        ));

        let resolved = super::super::events::resolve_event_handle(&state, event).unwrap();
        assert!(resolved.signal(&state.hooks));
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            None
        ));
        assert!(resolved.reset());
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            None
        ));

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_wait(wait, event, Some(100)).unwrap();
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            Some(100)
        ));
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            None
        ));
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_wait(wait, event, Some(0)).unwrap();
        }
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_WAIT, wait)),
            Some(0)
        ));
    }

    #[test]
    fn wait_wait_drain_publishes_exact_target_without_poll_deadline() {
        let state = Arc::new(test_state());
        let event = super::super::events::create_runtime_event(&state, 7).unwrap();
        let wait = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let wait = tp
                .create_wait(0x1000, 0x2000, Environment::default())
                .expect("wait capacity");
            tp.set_wait(wait, event, None).unwrap();
            wait
        };
        let blocked = start_wait_wait(&state, wait, false, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_WAIT, _))
                })
            ));
        }
    }

    #[test]
    fn timer_wait_target_distinguishes_due_pending_and_running_work() {
        let state = test_state();
        let timer = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_timer(0x1000, 0x2000, Environment::default())
                .expect("timer capacity")
        };
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            None
        ));

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_timer(timer, Some(100), 0).unwrap();
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            Some(100)
        ));

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_timer(timer, Some(0), 0).unwrap();
        }
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            None
        ));

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            assert!(tp.pop_timer(timer, 0).is_some());
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            None
        ));
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.finish_timer(timer, 0);
        }
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            None
        ));
    }

    #[test]
    fn timer_drain_blocks_until_a_running_callback_completes() {
        let state = Arc::new(test_state());
        let timer = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_timer(0x1000, 0x2000, Environment::default())
                .expect("timer capacity")
        };
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_timer(timer, Some(0), 0).unwrap();
            assert!(tp.pop_timer(timer, 0).is_some());
        }

        let blocked = start_timer_wait(&state, timer, false, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_TIMER, _))
                })
            ));
        }

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.finish_timer(timer, 0);
        }
        assert!(matches!(
            start_timer_wait(&state, timer, false, 7),
            Ok(CallbackStart::Return(0))
        ));
        assert!(
            !state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .contains_key(&7)
        );
    }

    #[test]
    fn finishing_a_timer_callback_signals_parallel_waiters() {
        let state = Arc::new(test_state());
        let memory = GuestMemory::new();
        let mut cpu = CpuState::new(0x1000, 0x2000);
        cpu.gs_base = 0x3000;
        state.attach_scheduler(&cpu, &memory).unwrap();

        let timer = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_timer(0x1000, 0x2000, Environment::default())
                .expect("timer capacity")
        };
        let raw = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.set_timer(timer, Some(0), 0).unwrap();
            tp.pop_timer(timer, 0).expect("matured timer")
        };
        let invocation = timer_invocation(raw);
        let instance = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.begin_instance(false).expect("instance capacity")
        };
        let mut pump = PumpTask {
            state: Arc::clone(&state),
            drain: Drain::Timer(timer),
            active: Some((invocation, instance)),
            finishing: None,
            cleanup_pending: None,
            finalizers: VecDeque::new(),
            nested: None,
            io_stack: [0; 2],
            io_stack_len: 0,
        };
        let before = state.hooks.wake_generation();
        pump.finish_active();
        assert_eq!(state.hooks.wake_generation(), before);
        pump.finish_invocation();
        assert!(state.hooks.wake_generation() > before);
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_TIMER, timer)),
            None
        ));
    }

    #[test]
    fn cleanup_group_close_target_waits_exactly_for_running_work() {
        let (state, _clock) = cleanup_test_state();
        let (group, work) = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let group = tp.create_cleanup_group().expect("cleanup group capacity");
            let work = tp
                .create_work(0x1000, 0x2000, cleanup_environment(group))
                .expect("work capacity");
            assert!(tp.submit_work(work, 1));
            assert!(tp.pop_first_work().is_some());
            (group, work)
        };

        let blocked = start_close_cleanup_group_members(&state, group, false, 0, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_CLEANUP_GROUP, _))
                })
            ));
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            None
        ));
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.finish_work(work);
        }
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            None
        ));
        assert!(matches!(
            start_close_cleanup_group_members(&state, group, false, 0, 7).unwrap(),
            CallbackStart::Return(0)
        ));
        {
            let tp = state.threadpool().lock().expect("threadpool state");
            assert!(tp.cleanup_groups.contains_key(&group));
            assert!(!tp.cleanup_groups[&group].closing);
            assert!(!tp.works.contains_key(&work));
        }
    }

    #[test]
    fn cleanup_group_close_uses_immediate_retry_only_for_pumpable_work() {
        let (state, _clock) = cleanup_test_state();
        let group = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let group = tp.create_cleanup_group().expect("cleanup group capacity");
            assert!(tp.queue_simple(0x1000, 0x2000, cleanup_environment(group)));
            group
        };

        let blocked = start_close_cleanup_group_members(&state, group, false, 0, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: Some(0),
                    target: Some((TP_WAIT_TARGET_CLEANUP_GROUP, _))
                })
            ));
        }
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            Some(0)
        ));
    }

    #[test]
    fn cleanup_group_close_preserves_exact_timer_deadline() {
        let (state, clock) = cleanup_test_state();
        let group = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let group = tp.create_cleanup_group().expect("cleanup group capacity");
            let timer = tp
                .create_timer(0x1000, 0x2000, cleanup_environment(group))
                .expect("timer capacity");
            assert_eq!(
                tp.set_timer(timer, Some(5 * TICKS_PER_MILLI), 0),
                Some(false)
            );
            group
        };

        let blocked = start_close_cleanup_group_members(&state, group, false, 0, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: Some(deadline),
                    target: Some((TP_WAIT_TARGET_CLEANUP_GROUP, _))
                }) if *deadline == 5 * TICKS_PER_MILLI
            ));
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            Some(5 * TICKS_PER_MILLI)
        ));
        clock.advance(5 * TICKS_PER_MILLI);
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            Some(5 * TICKS_PER_MILLI)
        ));
    }

    #[test]
    fn cleanup_group_close_tracks_wait_object_readiness() {
        let (state, _clock) = cleanup_test_state();
        let event = super::super::events::create_runtime_event(&state, 7).unwrap();
        let group = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let group = tp.create_cleanup_group().expect("cleanup group capacity");
            let wait = tp
                .create_wait(0x1000, 0x2000, cleanup_environment(group))
                .expect("wait capacity");
            assert_eq!(tp.set_wait(wait, event, None), Some(false));
            group
        };

        let blocked = start_close_cleanup_group_members(&state, group, false, 0, 7);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_CLEANUP_GROUP, _))
                })
            ));
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            None
        ));
        let resolved = super::super::events::resolve_event_handle(&state, event).unwrap();
        assert!(resolved.signal(&state.hooks));
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            None
        ));
        assert!(resolved.reset());
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_CLEANUP_GROUP, group)),
            None
        ));
    }

    #[test]
    fn legacy_timer_delete_target_distinguishes_running_pumpable_and_complete_work() {
        let state = test_state();
        let timer = running_legacy_timer(&state, 0);
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_TIMER, timer)),
            None
        ));
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            let object = tp.legacy_timers.get_mut(&timer).unwrap();
            object.deletion_wait = true;
        }
        finish_legacy_timer(&state, timer);
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_TIMER, timer)),
            None
        ));

        let pending = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_timer(0, 0x1000, 0x2000, 0, 0)
                .expect("legacy timer capacity")
        };
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_TIMER, pending)),
            None
        ));
    }

    #[test]
    fn legacy_queue_delete_target_distinguishes_running_pumpable_and_idle_work() {
        let state = test_state();
        let queue = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_queue().expect("legacy queue capacity")
        };
        let running = running_legacy_timer(&state, queue);
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_QUEUE, queue)),
            None
        ));
        finish_legacy_timer(&state, running);
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_QUEUE, queue)),
            None
        ));

        let pending = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_timer(queue, 0x1000, 0x2000, 0, 0)
                .expect("legacy timer capacity")
        };
        assert!(wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_QUEUE, queue)),
            None
        ));
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            assert!(tp.pop_first_legacy_timer(0).is_some());
        }
        assert!(!wait_ready(
            &state,
            7,
            Some((TP_WAIT_TARGET_LEGACY_QUEUE, queue)),
            None
        ));
        finish_legacy_timer(&state, pending);
    }

    #[test]
    fn matured_legacy_timer_deletion_publishes_exact_target_and_own_deadline() {
        let state = test_state();
        let timer = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_timer(0, 0x1000, 0x2000, 0, 0)
                .expect("legacy timer capacity")
        };

        let blocked = delete_timer_queue_timer_service(&state, 7, 0, timer, u64::MAX);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: Some(0),
                    target: Some((TP_WAIT_TARGET_LEGACY_TIMER, _))
                })
            ));
        }

        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            assert!(tp.pop_first_legacy_timer(0).is_some());
        }
        finish_legacy_timer(&state, timer);
        assert!(delete_timer_queue_timer_service(&state, 7, 0, timer, u64::MAX).unwrap());
    }

    #[test]
    fn synchronous_timer_deletion_waits_for_a_running_callback() {
        let state = test_state();
        let timer = running_legacy_timer(&state, 0);

        let blocked = delete_timer_queue_timer_service(&state, 7, 0, timer, u64::MAX);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_LEGACY_TIMER, _))
                })
            ));
        }

        finish_legacy_timer(&state, timer);
        assert!(delete_timer_queue_timer_service(&state, 7, 0, timer, u64::MAX).unwrap());
        assert!(
            !state
                .threadpool()
                .lock()
                .expect("threadpool state")
                .legacy_timers
                .contains_key(&timer)
        );
    }

    #[test]
    fn timer_completion_event_is_signaled_after_a_running_callback() {
        let state = test_state();
        let timer = running_legacy_timer(&state, 0);
        let event = super::super::events::create_runtime_event(&state, 7).unwrap();
        assert_eq!(
            super::super::events::wait_for_objects(&state, 7, &[event], false, 0).unwrap(),
            WAIT_TIMEOUT
        );

        assert!(delete_timer_queue_timer_service(&state, 7, 0, timer, event).unwrap());
        assert_eq!(
            super::super::events::wait_for_objects(&state, 7, &[event], false, 0).unwrap(),
            WAIT_TIMEOUT
        );

        finish_legacy_timer(&state, timer);
        {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            assert!(tp.pop_ready(&state, 7, 0).is_none());
        }
        assert_eq!(
            super::super::events::wait_for_objects(&state, 7, &[event], false, 0).unwrap(),
            0
        );
    }

    #[test]
    fn synchronous_queue_deletion_waits_for_the_last_running_callback() {
        let state = test_state();
        let queue = {
            let mut tp = state.threadpool().lock().expect("threadpool state");
            tp.create_legacy_queue().expect("legacy queue capacity")
        };
        let timer = running_legacy_timer(&state, queue);

        let blocked = delete_timer_queue_ex_service(&state, 7, queue, u64::MAX);
        assert!(matches!(blocked, Err(ExitReason::GuestBlocked)));
        {
            let table = state.threads.lock().expect("guest thread table");
            assert!(matches!(
                table.waits.get(&7),
                Some(super::super::threads::Pending::Threadpool {
                    deadline: None,
                    target: Some((TP_WAIT_TARGET_LEGACY_QUEUE, _))
                })
            ));
        }
        finish_legacy_timer(&state, timer);

        assert!(delete_timer_queue_ex_service(&state, 7, queue, u64::MAX).unwrap());
        assert!(
            !state
                .threadpool()
                .lock()
                .expect("threadpool state")
                .legacy_queues
                .contains_key(&queue)
        );
    }
}
