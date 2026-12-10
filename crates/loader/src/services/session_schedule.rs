// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic process turns. Each process owns its own address space and
//! CPU engine on a native worker; the queue admits only one guest process
//! at a time. Guest threads are still scheduled by their process's scheduler.

use super::Clock;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Condvar, Mutex};

const MAX_PROCESSES: usize = 64;

#[derive(Default)]
struct Queue {
    processes: VecDeque<u32>,
    idle: BTreeMap<u32, Option<u64>>,
    deadlocked: bool,
}

#[derive(Default)]
pub(crate) struct SessionSchedule {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl SessionSchedule {
    /// Reserve a process before its native worker begins. A starting process
    /// participates in the queue, so an idle parent cannot advance time past it.
    pub(crate) fn register(&self, pid: u32) -> bool {
        self.register_with_ownership(pid).is_some()
    }

    /// Register a process and report whether this call inserted it. A nested
    /// scheduler for the same process must be able to fail without cancelling
    /// the registration owned by the scheduler that is already running.
    pub(crate) fn register_with_ownership(&self, pid: u32) -> Option<bool> {
        let mut queue = self.queue.lock().expect("session process queue");
        if queue.processes.contains(&pid) {
            return Some(false);
        }
        if queue.processes.len() >= MAX_PROCESSES {
            return None;
        }
        if queue.processes.is_empty() {
            queue.deadlocked = false;
        }
        queue.processes.push_back(pid);
        queue.idle.clear();
        self.changed.notify_all();
        Some(true)
    }

    pub(crate) fn registered(&self, pid: u32) -> bool {
        self.queue
            .lock()
            .expect("session process queue")
            .processes
            .contains(&pid)
    }

    pub(crate) fn claim(&self, pid: u32) -> bool {
        let mut queue = self.queue.lock().expect("session process queue");
        while queue.processes.front() != Some(&pid) {
            queue = self.changed.wait(queue).expect("session process queue");
        }
        !queue.deadlocked
    }

    /// An idle process supplies its next guest deadline (if any). Advance the
    /// shared guest clock only when every process has had an idle turn since
    /// the last progress. An infinite wait in one process cannot deadlock peers.
    pub(crate) fn yield_turn(
        &self,
        pid: u32,
        idle: Option<Option<u64>>,
        progressed: bool,
        clock: &dyn Clock,
    ) {
        let mut queue = self.queue.lock().expect("session process queue");
        assert_eq!(queue.processes.front(), Some(&pid));
        if progressed || idle.is_none() {
            queue.idle.clear();
        }
        if let Some(deadline) = idle {
            queue.idle.insert(pid, deadline);
        }
        if queue.idle.len() == queue.processes.len() {
            if let Some(deadline) = queue.idle.values().flatten().copied().min() {
                clock.sleep(deadline.saturating_sub(clock.performance_count()));
                queue.idle.clear();
            } else {
                queue.deadlocked = true;
            }
        }
        queue.processes.pop_front();
        queue.processes.push_back(pid);
        self.changed.notify_all();
    }

    pub(crate) fn leave(&self, pid: u32) {
        let mut queue = self.queue.lock().expect("session process queue");
        queue.processes.retain(|entry| *entry != pid);
        queue.idle.clear();
        self.changed.notify_all();
    }

    pub(crate) fn wait_empty(&self) {
        let mut queue = self.queue.lock().expect("session process queue");
        while !queue.processes.is_empty() {
            queue = self.changed.wait(queue).expect("session process queue");
        }
    }
}
