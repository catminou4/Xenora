// SPDX-License-Identifier: GPL-3.0-or-later

//! Partial Win32 thread-pool pools, callback environments, work/timer/wait
//! objects, cleanup groups and transient callback instances.
//!
//! Xenora models this as a synthetic cooperative queue: callbacks run on the
//! scheduler's guest thread at explicit threadpool waits or service wait/yield
//! boundaries. No host worker thread is created, callbacks do not run in
//! parallel, and pool priorities/limits are bounded metadata rather than
//! Windows scheduling fidelity. Timers use the guest clock. Wait objects poll
//! their target handle at cooperative boundaries; finite timeouts are fixed
//! when the wait is armed. This is enough for bounded import resolution and
//! callback sequencing, but it is not a Windows thread-pool implementation.

use super::events::{TICKS_PER_MILLI, WAIT_TIMEOUT};
use super::{ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ServicesState};
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, ImportRegistry};
use crate::memory::{GuestMemory, MemoryError};
use super::events::{TICKS_PER_MILLI, WAIT_TIMEOUT, Waitable};
use super::threads::ThreadRequest;
use super::{
    ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, KERNEL32, ServicesState,
};
use crate::cpu::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::GuestMemory;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_POOLS: usize = 64;
const MAX_CLEANUP_GROUPS: usize = 64;
const MAX_OBJECTS: usize = 1024;
const MAX_SIMPLE_PENDING: usize = 1024;
const MAX_INSTANCES: usize = 1024;
const MAX_FINALIZERS: usize = 32;
const ENVIRON_SIZE: u32 = 72;
const ENVIRON_VERSION: u32 = 3;
const TP_CALLBACK_PRIORITY_NORMAL: u32 = 1;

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
const THREADPOOL_API: &str = "api-ms-win-core-threadpool-l1-1-0.dll";
const THREADPOOL_API_2: &str = "api-ms-win-core-threadpool-l1-2-0.dll";
const THREADPOOL_API_DOWNLEVEL: &str = "api-ms-win-downlevel-kernel32-l1-1-0.dll";
const THREADPOOL_LEGACY_API: &str = "api-ms-win-core-threadpool-legacy-l1-1-0.dll";

#[derive(Clone, Copy)]
struct LegacyJob {
    callback: u64,
    context: u64,
    timer: Option<u64>,
}

struct LegacyWorker {
    timer: Option<u64>,
    id: u32,
    object: Arc<Mutex<Waitable>>,
}

struct LegacyTimer {
    callback: u64,
    context: u64,
    due: Option<u64>,
    period: u32,
    running: u32,
    deleted: bool,
}

#[derive(Clone, Copy)]
enum CallbackObject {
    Work(u64),
    Timer(u64),
    Wait(u64),
}

#[derive(Clone, Copy)]
struct CallbackInstance {
    token: u64,
    object: CallbackObject,
    associated: bool,
    long: bool,
}

#[derive(Clone, Copy, Debug)]
struct WorkObject {
    callback: u64,
    context: u64,
    pending: u64,
    running: u64,
    pending: u32,
    running: u32,
    associated: u32,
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
    associated: u32,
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
    associated: u32,
    closed: bool,
    environment: Environment,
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
    waits: BTreeMap<u64, WaitObject>,
    wait_queue: VecDeque<u64>,
    next_instance: u64,
    pub(crate) instances: BTreeMap<u64, CallbackInstance>,
    module_catalog: super::modules::ModuleCatalog,
    trampolines: crate::imports::DynamicTrampolines,
}

impl ThreadpoolState {
    fn object_count(&self) -> usize {
        self.works.len() + self.timers.len() + self.waits.len()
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
    legacy_jobs: VecDeque<LegacyJob>,
    legacy_timers: BTreeMap<u64, LegacyTimer>,
    legacy_workers: Vec<LegacyWorker>,
    sync_deletes: BTreeMap<u64, u64>,
    callback_instances: BTreeMap<u64, CallbackInstance>,
}

impl ThreadpoolState {
    fn begin_instance(&mut self, teb: u64, object: CallbackObject) -> Option<u64> {
        let token = self.next_id.checked_add(1)?;
        self.next_id = token;
        self.callback_instances.insert(
            teb,
            CallbackInstance {
                token,
                object,
                associated: true,
                long: false,
            },
        );
        Some(token)
    }

    fn end_instance(&mut self, teb: u64, now: u64) {
        let Some(instance) = self.callback_instances.remove(&teb) else {
            return;
        };
        if instance.associated {
            self.release_association(instance.object);
        }
        match instance.object {
            CallbackObject::Work(id) => self.finish_work(id),
            CallbackObject::Timer(id) => self.finish_timer(id, now),
            CallbackObject::Wait(id) => self.finish_wait(id),
        }
    }

    fn release_association(&mut self, object: CallbackObject) {
        match object {
            CallbackObject::Work(id) => {
                if let Some(work) = self.works.get_mut(&id) {
                    work.associated = work.associated.saturating_sub(1);
                }
            }
            CallbackObject::Timer(id) => {
                if let Some(timer) = self.timers.get_mut(&id) {
                    timer.associated = timer.associated.saturating_sub(1);
                }
            }
            CallbackObject::Wait(id) => {
                if let Some(wait) = self.waits.get_mut(&id) {
                    wait.associated = wait.associated.saturating_sub(1);
                }
            }
        }
    }
    fn refresh_legacy_workers(&mut self) {
        let mut finished = Vec::new();
        self.legacy_workers.retain(|worker| {
            let ended = matches!(
                *worker.object.lock().expect("guest thread object"),
                Waitable::Thread {
                    exit_code: Some(_),
                    ..
                }
            );
            if ended {
                finished.push(worker.timer);
            }
            !ended
        });
        for timer in finished.into_iter().flatten() {
            if let Some(entry) = self.legacy_timers.get_mut(&timer) {
                entry.running = entry.running.saturating_sub(1);
            }
            self.remove_legacy_timer_if_finished(timer);
        }
    }

    fn remove_legacy_timer_if_finished(&mut self, id: u64) {
        if self
            .legacy_timers
            .get(&id)
            .is_some_and(|timer| timer.deleted && timer.running == 0)
            && !self.sync_deletes.values().any(|waiting| *waiting == id)
        {
            self.legacy_timers.remove(&id);
        }
    }

    fn queue_due_legacy_timers(&mut self, now: u64) {
        for (&id, timer) in &mut self.legacy_timers {
            if timer.deleted || !timer.due.is_some_and(|due| due <= now) {
                continue;
            }
            self.legacy_jobs.push_back(LegacyJob {
                callback: timer.callback,
                context: timer.context,
                timer: Some(id),
            });
            timer.running = timer.running.saturating_add(1);
            timer.due = if timer.period == 0 {
                None
            } else {
                Some(now.saturating_add(u64::from(timer.period).saturating_mul(TICKS_PER_MILLI)))
            };
        }
    }

    fn legacy_deadline(&self) -> Option<u64> {
        self.legacy_timers
            .values()
            .filter(|timer| !timer.deleted)
            .filter_map(|timer| timer.due)
            .min()
    }

    fn create_work(&mut self, callback: u64, context: u64) -> Option<u64> {
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        self.works.insert(
            id,
            WorkObject {
                callback,
                context,
                pending: 0,
                running: 0,
                associated: 0,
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
        work.associated = work.associated.saturating_add(1);
        Some((id, work.callback, work.context))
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
                associated: 0,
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

    fn any_timer_due(&self, target: u64, now: u64) -> Option<u64> {
        let timer = self.timers.get(&target)?;
        if timer.pending == 0 {
            return None;
        }
        Some(timer.due.unwrap_or(now).max(now))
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
        timer.associated = timer.associated.saturating_add(1);
        Some((id, timer.callback, timer.context))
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
                associated: 0,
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
        wait_mut.associated = wait_mut.associated.saturating_add(1);
        Some((id, wait_mut.callback, wait_mut.context, wait_result as u32))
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
        let wait = self
            .wait_queue
            .iter()
            .filter_map(|id| self.waits.get(id))
            .filter(|wait| wait.pending > 0)
            .filter_map(|wait| wait.timeout_deadline)
            .min();
        timer.into_iter().chain(wait).min()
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
            });
        }
        self.pop_first_work()
            .or_else(|| self.pop_first_timer(now))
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
        let wait_ids: Vec<u64> = self
            .waits
            .iter()
            .filter_map(|(&id, wait)| (wait.environment.cleanup_group == group).then_some(id))
            .collect();
        self.works
            .retain(|_, work| work.environment.cleanup_group != group);
        self.timers
            .retain(|_, timer| timer.environment.cleanup_group != group);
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
        || tp.waits.values().any(|wait| {
            wait.environment.cleanup_group == group && (wait.pending > 0 || wait.running > 0)
        })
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

#[derive(Clone, Copy, Debug)]
enum Drain {
    Any,
    Work(u64),
    Timer(u64),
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
    }
}

fn pop_drain(state: &Arc<ServicesState>, drain: Drain, teb: u64) -> Option<Invocation> {
    let now = state.clock.performance_count();
    let mut tp = state.threadpool().lock().expect("threadpool state");
    match drain {
        Drain::Any => tp.pop_ready(state, teb, now),
        Drain::Work(work) => tp.pop_work(work).map(work_invocation),
        Drain::Timer(timer) => tp.pop_timer(timer, now).map(timer_invocation),
        Drain::Wait(wait) => tp
            .pop_wait_ready(wait, state, teb, now)
            .map(wait_invocation),
    }
}

fn invocation_args(instance: u64, invocation: Invocation) -> [u64; 4] {
    [
        instance,
        invocation.context,
        invocation.object,
        u64::from(invocation.wait_result),
    ]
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
    Ok(CallbackStart::Call {
        task: Box::new(PumpTask {
            state: Arc::clone(state),
            drain,
            active: Some((invocation, instance)),
            finishing: None,
            cleanup_pending: None,
            finalizers: VecDeque::new(),
            nested: None,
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
                let mut tp = self.state.threadpool().lock().expect("threadpool state");
                tp.finish_invocation(invocation, now);
                self.cleanup_pending = Some(invocation.cleanup_group);
            } else {
                self.finishing = Some(invocation);
            }
        }
    }

    fn finish_invocation(&mut self) {
        let mut tp = self.state.threadpool().lock().expect("threadpool state");
        if let Some(invocation) = self.finishing.take() {
            let now = self.state.clock.performance_count();
            tp.finish_invocation(invocation, now);
            tp.finish_cleanup_activity(invocation.cleanup_group);
        }
        if let Some(group) = self.cleanup_pending.take() {
            tp.finish_cleanup_activity(group);
        }
    }
}

impl CallbackTask for PumpTask {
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
    args: &Win64Args,
    teb: u64,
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
    let Some((id, callback, context)) = tp.pop_work(work) else {
        let associated = tp.works.get(&work).is_some_and(|work| work.associated != 0);
        drop(tp);
        if associated {
            state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .insert(
                    teb,
                    super::threads::Pending::Threadpool {
                        deadline: Some(
                            state
                                .clock
                                .performance_count()
                                .saturating_add(TICKS_PER_MILLI),
                        ),
                    },
                );
            return Err(ExitReason::GuestBlocked);
        }
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return Ok(CallbackStart::Return(0));
    };
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    let token = tp
        .begin_instance(teb, CallbackObject::Work(id))
        .ok_or(ExitReason::ServiceAbiViolation)?;
    drop(tp);
    start_invocation(state, Drain::Work(work), next)
    Ok(CallbackStart::Call {
        task: Box::new(WorkWait {
            state: Arc::clone(state),
            work: id,
        }),
        entry: callback,
        args: [token, context, work, 0],
    })
}

impl CallbackTask for WorkWait {
    fn resume(
        &mut self,
        _result: u64,
        teb: u64,
        _memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let mut tp = self.state.threadpool().lock().expect("threadpool state");
        tp.end_instance(teb, self.state.clock.performance_count());
        let Some((id, callback, context)) = tp.pop_work(self.work) else {
            return Ok(CallbackStep::Return(0));
        };
        let token = tp
            .begin_instance(teb, CallbackObject::Work(id))
            .ok_or(ExitReason::ServiceAbiViolation)?;
        drop(tp);
        self.work = id;
        Ok(CallbackStep::Call {
            entry: callback,
            args: [token, context, self.work, 0],
        })
    }
}

struct TimerWait {
    state: Arc<ServicesState>,
    timer: u64,
}

fn start_timer_wait(
    state: &Arc<ServicesState>,
    timer: u64,
    cancel: bool,
    teb: u64,
) -> Result<CallbackStart, ExitReason> {
    if timer == 0 {
        return Ok(CallbackStart::Return(0));
    }
    let now = state.clock.performance_count();
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if !tp.timers.contains_key(&timer) {
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return Ok(CallbackStart::Return(0));
    }
    if cancel {
        tp.cancel_timer_pending(timer);
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return Ok(CallbackStart::Return(0));
    }
    if let Some(next) = tp.pop_timer(timer, now).map(timer_invocation) {
    if let Some((id, callback, context)) = tp.pop_timer(timer, now) {
        let token = tp
            .begin_instance(teb, CallbackObject::Timer(id))
            .ok_or(ExitReason::ServiceAbiViolation)?;
        drop(tp);
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return start_invocation(state, Drain::Timer(timer), next);
        return Ok(CallbackStart::Call {
            task: Box::new(TimerWait {
                state: Arc::clone(state),
                timer: id,
            }),
            entry: callback,
            args: [token, context, timer, 0],
        });
    }
    let deadline = tp.any_timer_due(timer, now);
    let associated = tp
        .timers
        .get(&timer)
        .is_some_and(|timer| timer.associated != 0);
    drop(tp);
    if deadline.is_some() || associated {
        let deadline = deadline.unwrap_or_else(|| now.saturating_add(TICKS_PER_MILLI));
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .insert(
                teb,
                super::threads::Pending::Threadpool {
                    deadline: Some(deadline),
                },
            );
        return Err(ExitReason::GuestBlocked);
    }
    state
        .threads
        .lock()
        .expect("guest thread table")
        .waits
        .remove(&teb);
    Ok(CallbackStart::Return(0))
}

impl CallbackTask for TimerWait {
    fn resume(
        &mut self,
        _result: u64,
        teb: u64,
        _memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let now = self.state.clock.performance_count();
        let mut tp = self.state.threadpool().lock().expect("threadpool state");
        tp.end_instance(teb, now);
        let Some((id, callback, context)) = tp.pop_timer(self.timer, now) else {
            return Ok(CallbackStep::Return(0));
        };
        let token = tp
            .begin_instance(teb, CallbackObject::Timer(id))
            .ok_or(ExitReason::ServiceAbiViolation)?;
        drop(tp);
        self.timer = id;
        Ok(CallbackStep::Call {
            entry: callback,
            args: [token, context, self.timer, 0],
        })
    }
}

struct WaitWait {
    state: Arc<ServicesState>,
    wait: u64,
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
        return Ok(CallbackStart::Return(0));
    }
    let now = state.clock.performance_count();
    if let Some(next) = tp
        .pop_wait_ready(wait, state, teb, now)
        .map(wait_invocation)
    {
    if let Some((id, callback, context, wait_result)) = tp.pop_wait_ready(wait, state, teb) {
        let token = tp
            .begin_instance(teb, CallbackObject::Wait(id))
            .ok_or(ExitReason::ServiceAbiViolation)?;
        drop(tp);
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .remove(&teb);
        return start_invocation(state, Drain::Wait(wait), next);
        return Ok(CallbackStart::Call {
            task: Box::new(WaitWait {
                state: Arc::clone(state),
                wait: id,
            }),
            entry: callback,
            args: [token, context, wait, wait_result as u64],
        });
    }
    let deadline = tp.wait_deadline(wait, now);
    let has_pending = tp.waits.get(&wait).is_some_and(|w| w.pending > 0);
    let associated = tp.waits.get(&wait).is_some_and(|w| w.associated != 0);
    drop(tp);
    if has_pending || associated {
        let poll_deadline = deadline.or_else(|| Some(now.saturating_add(TICKS_PER_MILLI)));
        state
            .threads
            .lock()
            .expect("guest thread table")
            .waits
            .insert(
                teb,
                super::threads::Pending::Threadpool {
                    deadline: poll_deadline,
                },
            );
        return Err(ExitReason::GuestBlocked);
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
        let mut tp = self.state.threadpool().lock().expect("threadpool state");
        tp.end_instance(teb, self.state.clock.performance_count());
        let Some((id, callback, context, wait_result)) =
            tp.pop_wait_ready(self.wait, &self.state, teb)
        else {
            return Ok(CallbackStep::Return(0));
        };
        let token = tp
            .begin_instance(teb, CallbackObject::Wait(id))
            .ok_or(ExitReason::ServiceAbiViolation)?;
        drop(tp);
        self.wait = id;
        Ok(CallbackStep::Call {
            entry: callback,
            args: [token, context, self.wait, wait_result as u64],
        })
    }
}

/// Earliest deadline belonging specifically to one cleanup group. A close
/// operation also polls once per guest millisecond so completion of callbacks
/// already running on another guest thread is observed even when no timer or
/// wait deadline remains armed.
fn cleanup_group_deadline(tp: &ThreadpoolState, group: u64) -> Option<u64> {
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
pub(crate) fn legacy_deadline(state: &ServicesState) -> Option<u64> {
    state
        .threadpool()
        .lock()
        .expect("threadpool state")
        .legacy_deadline()
}

pub(crate) fn pump_legacy(
    state: &ServicesState,
    parent_teb: u64,
    memory: &mut GuestMemory,
) -> Result<(), ExitReason> {
    let job = {
        let mut tp = state.threadpool().lock().expect("threadpool state");
        tp.refresh_legacy_workers();
        tp.queue_due_legacy_timers(state.clock.performance_count());
        tp.legacy_jobs.pop_front()
    };
    let Some(job) = job else {
        return Ok(());
    };
    let handle = state.create_thread(
        parent_teb,
        memory,
        &ThreadRequest {
            stack: 0,
            start: job.callback,
            parameter: job.context,
            suspended: false,
            reservation: false,
            id_output: 0,
        },
    )?;
    if handle == 0 {
        return Err(ExitReason::ServiceAbiViolation);
    }
    let (object, _) = state
        .thread_handle(parent_teb, handle)
        .map_err(|_| ExitReason::ServiceAbiViolation)?;
    let id = match *object.lock().expect("guest thread object") {
        Waitable::Thread { id, .. } => id,
        _ => return Err(ExitReason::ServiceAbiViolation),
    };
    if job.timer.is_some() {
        let mut threads = state.threads.lock().expect("guest thread table");
        let cpu = threads
            .threads
            .get_mut(&id)
            .and_then(|thread| thread.cpu.as_mut())
            .ok_or(ExitReason::ServiceAbiViolation)?;
        cpu.set(crate::cpu::Register::Rdx, 1);
    }
    if !state.close_thread_waitable(handle) {
        return Err(ExitReason::ServiceAbiViolation);
    }
    state
        .threadpool()
        .lock()
        .expect("threadpool state")
        .legacy_workers
        .push(LegacyWorker {
            timer: job.timer,
            id,
            object,
        });
    state.hooks.signal();
    Ok(())
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "CallbackMayRunLong",
        ServiceStatus::Partial,
        move |args, cpu, _memory| {
            let mut tp = s.threadpool().lock().expect("threadpool state");
            let Some(instance) = tp
                .callback_instances
                .get_mut(&cpu.gs_base)
                .filter(|instance| instance.token == args.rcx)
            else {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            };
            if instance.long {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            instance.long = true;
            // The existing object callback path is cooperative and does not
            // guarantee another worker. FALSE is the documented capacity result.
            Ok(0)
        },
    );
    registry.alias(THREADPOOL_API_2, KERNEL32, "CallbackMayRunLong");

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "DisassociateCurrentThreadFromCallback",
        ServiceStatus::Partial,
        move |args, cpu, _memory| {
            let mut tp = s.threadpool().lock().expect("threadpool state");
            let Some(instance) = tp
                .callback_instances
                .get_mut(&cpu.gs_base)
                .filter(|instance| instance.token == args.rcx && instance.associated)
            else {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            };
            instance.associated = false;
            let object = instance.object;
            tp.release_association(object);
            s.hooks.signal();
            Ok(0)
        },
    );
    registry.alias(
        THREADPOOL_API_2,
        KERNEL32,
        "DisassociateCurrentThreadFromCallback",
    );

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "QueueUserWorkItem",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            if args.rcx == 0 || args.r8 & !0x10 != 0 || !s.hooks.is_attached() {
                return s.fail(
                    cpu.gs_base,
                    if args.r8 & !0x10 != 0 || args.rcx == 0 {
                        ERROR_INVALID_PARAMETER
                    } else {
                        ERROR_NOT_SUPPORTED
                    },
                    0,
                );
            }
            memory
                .fetch_instruction_byte(args.rcx)
                .map_err(ExitReason::MemoryFault)?;
            s.threadpool()
                .lock()
                .expect("threadpool state")
                .legacy_jobs
                .push_back(LegacyJob {
                    callback: args.rcx,
                    context: args.rdx,
                    timer: None,
                });
            s.hooks.signal();
            Ok(1)
        },
    );
    registry.alias(THREADPOOL_LEGACY_API, KERNEL32, "QueueUserWorkItem");

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "CreateTimerQueueTimer",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let due = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
            let period = args.get(5, memory).map_err(ExitReason::MemoryFault)? as u32;
            let flags = args.get(6, memory).map_err(ExitReason::MemoryFault)? as u32;
            if args.rcx == 0
                || args.rdx != 0
                || args.r8 == 0
                || flags & !(0x08 | 0x10) != 0
                || flags & 0x08 != 0 && period != 0
            {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            if !s.hooks.is_attached() {
                return s.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
            }
            memory
                .fetch_instruction_byte(args.r8)
                .map_err(ExitReason::MemoryFault)?;
            memory
                .write_u64(args.rcx, 0)
                .map_err(ExitReason::MemoryFault)?;
            let now = s.clock.performance_count();
            let mut tp = s.threadpool().lock().expect("threadpool state");
            let Some(id) = tp.next_id.checked_add(1) else {
                return s.fail(cpu.gs_base, ERROR_NOT_ENOUGH_MEMORY, 0);
            };
            tp.next_id = id;
            tp.legacy_timers.insert(
                id,
                LegacyTimer {
                    callback: args.r8,
                    context: args.r9,
                    due: Some(now.saturating_add(u64::from(due).saturating_mul(TICKS_PER_MILLI))),
                    period,
                    running: 0,
                    deleted: false,
                },
            );
            memory
                .write_u64(args.rcx, id)
                .map_err(ExitReason::MemoryFault)?;
            s.hooks.signal();
            Ok(1)
        },
    );
    registry.alias(THREADPOOL_LEGACY_API, KERNEL32, "CreateTimerQueueTimer");

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "DeleteTimerQueueTimer",
        ServiceStatus::Partial,
        move |args, cpu, _memory| {
            if args.rcx != 0 || args.rdx == 0 {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            if args.r8 != 0 && args.r8 != u64::MAX {
                return s.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
            }
            let teb = cpu.gs_base;
            let mut tp = s.threadpool().lock().expect("threadpool state");
            tp.refresh_legacy_workers();
            let retry = tp.sync_deletes.get(&teb).copied() == Some(args.rdx);
            let Some(timer) = tp.legacy_timers.get_mut(&args.rdx) else {
                return s.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            if timer.deleted && !retry {
                return s.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            timer.deleted = true;
            timer.due = None;
            let mut running = timer.running;
            let queued = tp
                .legacy_jobs
                .iter()
                .filter(|job| job.timer == Some(args.rdx))
                .count() as u32;
            tp.legacy_jobs.retain(|job| job.timer != Some(args.rdx));
            running = running.saturating_sub(queued);
            if let Some(timer) = tp.legacy_timers.get_mut(&args.rdx) {
                timer.running = running;
            }
            if args.r8 == u64::MAX && running != 0 {
                if tp.legacy_workers.iter().any(|worker| {
                    worker.timer == Some(args.rdx)
                        && s.threads.lock().expect("guest thread table").id_of(teb)
                            == Some(worker.id)
                }) {
                    return s.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                tp.sync_deletes.insert(teb, args.rdx);
                s.threads.lock().expect("guest thread table").waits.insert(
                    teb,
                    super::threads::Pending::Threadpool {
                        deadline: Some(s.clock.performance_count().saturating_add(TICKS_PER_MILLI)),
                    },
                );
                return Err(ExitReason::GuestBlocked);
            }
            tp.sync_deletes.remove(&teb);
            tp.legacy_timers.remove(&args.rdx);
            s.threads
                .lock()
                .expect("guest thread table")
                .waits
                .remove(&teb);
            if running != 0 {
                return s.fail(teb, 997, 0);
            }
            Ok(1)
        },
    );
    registry.alias(THREADPOOL_LEGACY_API, KERNEL32, "DeleteTimerQueueTimer");

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "CreateThreadpoolWork",
        ServiceStatus::Partial,
        move |args, cpu, _memory| {
            let callback = args.rcx;
            let context = args.rdx;
            if callback == 0 {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            let mut tp = s.threadpool().lock().expect("threadpool state");
            let Some(id) = tp.create_work(callback, context) else {
                return s.fail(cpu.gs_base, ERROR_NOT_ENOUGH_MEMORY, 0);
            };
            Ok(id)
        },
    );

enum CloseMembersAction {
    Complete,
    Block { deadline: Option<u64> },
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
    // previous poll registration before deciding whether the group is now idle.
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
    let s = Arc::clone(state);
    registry.register_callback_task(
        KERNEL32,
        "WaitForThreadpoolWorkCallbacks",
        ServiceStatus::Partial,
        move |args, teb, _cpu, _memory| start_work_wait(&s, args, teb),
    );

    let s = Arc::clone(state);
    registry.register_with_status(
        KERNEL32,
        "CloseThreadpoolWork",
        ServiceStatus::Partial,
        move |args, cpu, _memory| {
            let work = args.rcx;
            if work == 0 {
                return s.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            if !tp.cleanup_cancellations.contains_key(&group) {
                let calls = tp.cleanup_member_callbacks(group, cancel);
                if cancel {
                    tp.cancel_cleanup_group(group);
                }
                tp.cleanup_cancellations.insert(group, calls.into());
            }
            if cleanup_group_busy(&tp, group) {
                CloseMembersAction::Block {
                    deadline: cleanup_group_deadline(&tp, group),
                }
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
        CloseMembersAction::Block { deadline } => {
            let now = state.clock.performance_count();
            let deadline = deadline.or_else(|| Some(now.saturating_add(TICKS_PER_MILLI)));
            state
                .threads
                .lock()
                .expect("guest thread table")
                .waits
                .insert(teb, super::threads::Pending::Threadpool { deadline });
            Err(ExitReason::GuestBlocked)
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
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if work == 0 || !tp.works.contains_key(&work) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    } else {
        tp.close_work(work);
    }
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
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if tp.set_timer(timer, due, period_ms).is_none() {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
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
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(cancelled) = tp.set_timer(timer, due, period_ms) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    Ok(cancelled)
}

pub(crate) fn close_timer_service(
    state: &ServicesState,
    teb: u64,
    timer: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if timer == 0 || !tp.timers.contains_key(&timer) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    } else {
        tp.close_timer(timer);
    }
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
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if tp.set_wait(wait, handle, deadline).is_none() {
        return state.fail(teb, ERROR_INVALID_PARAMETER, ());
    }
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
    let mut tp = state.threadpool().lock().expect("threadpool state");
    let Some(cancelled) = tp.set_wait(wait, handle, deadline) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    Ok(cancelled)
}

pub(crate) fn close_wait_service(
    state: &ServicesState,
    teb: u64,
    wait: u64,
) -> Result<(), ExitReason> {
    let mut tp = state.threadpool().lock().expect("threadpool state");
    if wait == 0 || !tp.waits.contains_key(&wait) {
        state.fail(teb, ERROR_INVALID_PARAMETER, ())?;
    } else {
        tp.close_wait(wait);
    }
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
