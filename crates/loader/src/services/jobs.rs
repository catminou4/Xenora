// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded, non-nested Win32 jobs within the synthetic session.
//! Layouts and access rules follow Microsoft Learn's jobapi2.h, jobapi.h and
//! winnt.h JOBOBJECT_* documentation. Execution time is the synthetic clock
//! charge of one 100-nanosecond tick per executed guest instruction.

use super::session_namespace::{NamedObject, read_name};
use super::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, GuestObject, ServicesState,
};
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

const ASSIGN_PROCESS: u32 = 1;
const SET_ATTRIBUTES: u32 = 2;
const QUERY: u32 = 4;
const TERMINATE: u32 = 8;
const ALL_ACCESS: u32 = 0x001f_001f;
const ACTIVE_PROCESS: u32 = 8;
const PROCESS_MEMORY: u32 = 0x100;
const JOB_MEMORY: u32 = 0x200;
const KILL_ON_JOB_CLOSE: u32 = 0x2000;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;
const ERROR_PROCESS_ABORTED: u32 = 1067;
const BASIC_ACCOUNTING_SIZE: usize = 48;
const BASIC_LIMIT_SIZE: usize = 64;
const EXTENDED_LIMIT_SIZE: usize = 144;

#[derive(Default)]
struct ProcessState {
    job: Option<Arc<Job>>,
    // A turn ending in ExitProcess may be charged after the process has
    // released its membership. This reference cannot keep a job name alive.
    last_job: Weak<Job>,
    exited: bool,
    requested_exit: Option<u32>,
}

/// Shared identity for a queued child and its eventual running service state.
#[derive(Default)]
pub(crate) struct Process(Mutex<ProcessState>, AtomicU64);

impl Process {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn job(&self) -> Option<Arc<Job>> {
        self.0.lock().expect("job process").job.clone()
    }

    pub(super) fn requested_exit(&self) -> Option<u32> {
        self.0.lock().expect("job process").requested_exit
    }

    pub(super) fn request_exit(&self, code: u32) {
        let mut process = self.0.lock().expect("job process");
        if !process.exited {
            process.requested_exit.get_or_insert(code);
        }
    }

    pub(super) fn finish(&self) {
        let job = {
            let mut process = self.0.lock().expect("job process");
            if process.exited {
                return;
            }
            process.exited = true;
            let job = process.job.take();
            if let Some(job) = &job {
                process.last_job = Arc::downgrade(job);
            }
            job
        };
        if let Some(job) = job {
            job.0.lock().expect("guest job").members.retain(|member| {
                !std::ptr::eq(member.as_ptr(), self) && member.strong_count() != 0
            });
        }
    }

    pub(super) fn record_instructions(&self, instructions: u64) {
        let job = {
            let process = self.0.lock().expect("job process");
            process.job.clone().or_else(|| process.last_job.upgrade())
        };
        if let Some(job) = job {
            let mut data = job.0.lock().expect("guest job");
            data.instructions = data.instructions.saturating_add(instructions);
        }
    }

    /// Check a mapped-byte growth against both limits using the actual
    /// process usage and the most recent committed usage of other members.
    /// Guest execution and memory growth are serialized within a session.
    pub(crate) fn allows_memory_growth(&self, current: u64, additional: u64) -> bool {
        let Some(next) = current.checked_add(additional) else {
            return false;
        };
        let Some(job) = self.job() else {
            return true;
        };
        let mut data = job.0.lock().expect("guest job");
        data.prune_members();
        let (_, others) = data.memory_usage(Some(self));
        data.allows_memory(next, others)
    }

    /// Synchronize real guest mapped bytes after a successful allocation,
    /// deallocation, or scheduler admission. Peaks are in guest bytes.
    pub(crate) fn record_memory_usage(&self, total: u64) {
        self.1.store(total, Ordering::Release);
        if let Some(job) = self.job() {
            let mut data = job.0.lock().expect("guest job");
            data.prune_members();
            data.update_memory_peaks();
        }
    }

    pub(super) fn inherit_job(&self, child: &Arc<Process>) -> Result<(), u32> {
        match self.job() {
            Some(job) => job.assign(child),
            None => Ok(()),
        }
    }
}

#[derive(Default)]
struct JobState {
    handles: usize,
    flags: u32,
    active_limit: u32,
    process_memory_limit: u64,
    job_memory_limit: u64,
    peak_process_memory: u64,
    peak_job_memory: u64,
    members: Vec<Weak<Process>>,
    total_processes: u32,
    limit_terminations: u32,
    instructions: u64,
}

impl JobState {
    fn prune_members(&mut self) {
        self.members.retain(|member| {
            member
                .upgrade()
                .is_some_and(|process| !process.0.lock().expect("job process").exited)
        });
    }

    fn memory_usage(&self, except: Option<&Process>) -> (u64, u128) {
        let mut maximum = 0;
        let mut total = 0_u128;
        for member in &self.members {
            let Some(process) = member.upgrade() else {
                continue;
            };
            if except.is_some_and(|except| std::ptr::eq(except, process.as_ref())) {
                continue;
            }
            let bytes = process.1.load(Ordering::Acquire);
            maximum = maximum.max(bytes);
            total += u128::from(bytes);
        }
        (maximum, total)
    }

    fn allows_memory(&self, process: u64, others: u128) -> bool {
        (self.flags & PROCESS_MEMORY == 0 || process <= self.process_memory_limit)
            && (self.flags & JOB_MEMORY == 0
                || others + u128::from(process) <= u128::from(self.job_memory_limit))
    }

    fn update_memory_peaks(&mut self) {
        let (maximum, total) = self.memory_usage(None);
        self.peak_process_memory = self.peak_process_memory.max(maximum);
        self.peak_job_memory = self
            .peak_job_memory
            .max(total.min(u128::from(u64::MAX)) as u64);
    }
}

#[derive(Default)]
pub(super) struct Job(Mutex<JobState>);

impl Job {
    fn assign(self: &Arc<Self>, process: &Arc<Process>) -> Result<(), u32> {
        let mut data = self.0.lock().expect("guest job");
        data.prune_members();
        let mut target = process.0.lock().expect("job process");
        if target.exited || target.requested_exit.is_some() {
            return Err(ERROR_ACCESS_DENIED);
        }
        if target.job.is_some() {
            return Err(ERROR_ACCESS_DENIED);
        }
        if data.flags & ACTIVE_PROCESS != 0 && data.members.len() >= data.active_limit as usize {
            data.total_processes = data.total_processes.saturating_add(1);
            data.limit_terminations = data.limit_terminations.saturating_add(1);
            target.requested_exit = Some(ERROR_NOT_ENOUGH_QUOTA);
            return Err(ERROR_ACCESS_DENIED);
        }
        let (_, other_bytes) = data.memory_usage(None);
        if !data.allows_memory(process.1.load(Ordering::Acquire), other_bytes) {
            // This bounded model validates all existing mapped bytes before
            // admitting a process, rather than ignoring pre-assignment use.
            return Err(ERROR_NOT_ENOUGH_QUOTA);
        }
        data.total_processes = data.total_processes.saturating_add(1);
        target.job = Some(Arc::clone(self));
        data.members.push(Arc::downgrade(process));
        data.update_memory_peaks();
        Ok(())
    }

    fn terminate_members(data: &JobState, code: u32) {
        for member in &data.members {
            if let Some(process) = member.upgrade() {
                process.request_exit(code);
            }
        }
    }
}

/// A guest-visible handle reference. Temporary Arc clones for queries and
/// process membership do not prevent the last handle's kill-on-close action.
pub(super) struct JobHandle(Arc<Job>);

impl JobHandle {
    fn new(job: Arc<Job>) -> Self {
        job.0.lock().expect("guest job").handles += 1;
        Self(job)
    }
}

impl Clone for JobHandle {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.0))
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        let mut data = self.0.0.lock().expect("guest job");
        data.handles -= 1;
        if data.handles == 0 && data.flags & KILL_ON_JOB_CLOSE != 0 {
            Job::terminate_members(&data, ERROR_PROCESS_ABORTED);
        }
    }
}

fn get_job(state: &ServicesState, handle: u64, required: u32) -> Result<Arc<Job>, u32> {
    let objects = state.objects.lock().expect("guest object state");
    if objects.owned_handle(handle, state.process_id).is_none() {
        return Err(ERROR_INVALID_HANDLE);
    }
    match objects.handles.get(&handle) {
        Some(GuestObject::Job { state, access }) if access & required == required => {
            Ok(Arc::clone(&state.0))
        }
        Some(GuestObject::Job { .. }) => Err(ERROR_ACCESS_DENIED),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

fn create_or_open(
    state: &ServicesState,
    memory: &GuestMemory,
    teb: u64,
    name: u64,
    wide: bool,
    create: bool,
    access: u32,
) -> Result<u64, ExitReason> {
    if access & !ALL_ACCESS != 0 {
        return state.fail(teb, ERROR_ACCESS_DENIED, 0);
    }
    let name = if name == 0 && create {
        None
    } else {
        match read_name(memory, name, wide) {
            Ok(name) => Some(name),
            Err(error) => return state.fail(teb, error, 0),
        }
    };
    // Every named object creator locks the namespace before the handle table.
    let mut named = state.session.named.lock().expect("session namespace");
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    let (job, already_exists) = match name.as_deref().and_then(|name| named.get(name)) {
        Some(NamedObject::Job(job)) => match job.upgrade() {
            Some(job) => (job, true),
            None => return state.fail(teb, ERROR_FILE_NOT_FOUND, 0),
        },
        Some(_) => return state.fail(teb, ERROR_INVALID_HANDLE, 0),
        None if create => {
            let job = Arc::new(Job::default());
            if let Some(name) = name
                && let Err(error) = named.insert(name, NamedObject::Job(Arc::downgrade(&job)))
            {
                return state.fail(teb, error, 0);
            }
            (job, false)
        }
        None => return state.fail(teb, ERROR_FILE_NOT_FOUND, 0),
    };
    objects.insert_handle(
        handle,
        GuestObject::Job {
            state: JobHandle::new(job),
            access,
        },
    );
    if create {
        state.set_last_error(
            teb,
            if already_exists {
                ERROR_ALREADY_EXISTS
            } else {
                0
            },
        );
    }
    Ok(handle)
}

fn limit_size(class: u32) -> Option<usize> {
    match class {
        2 => Some(BASIC_LIMIT_SIZE),
        9 => Some(EXTENDED_LIMIT_SIZE),
        _ => None,
    }
}

fn set_information(job: &Job, class: u32, buffer: &[u8]) -> Result<(), u32> {
    let flags = u32::from_le_bytes(buffer[16..20].try_into().expect("limit flags"));
    let active = u32::from_le_bytes(buffer[40..44].try_into().expect("active limit"));
    let supported = ACTIVE_PROCESS
        | if class == 9 {
            KILL_ON_JOB_CLOSE | PROCESS_MEMORY | JOB_MEMORY
        } else {
            0
        };
    if flags & !supported != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if flags & ACTIVE_PROCESS != 0 && active == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut data = job.0.lock().expect("guest job");
    if class == 2 {
        // The basic class cannot set or clear extended-only flags.
        data.flags = (data.flags & !ACTIVE_PROCESS) | flags;
    } else {
        let process_limit = u64::from_le_bytes(buffer[112..120].try_into().expect("process limit"));
        let job_limit = u64::from_le_bytes(buffer[120..128].try_into().expect("job limit"));
        if (flags & PROCESS_MEMORY != 0 && process_limit == 0)
            || (flags & JOB_MEMORY != 0 && job_limit == 0)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        data.prune_members();
        let (maximum, total) = data.memory_usage(None);
        if (flags & PROCESS_MEMORY != 0 && maximum > process_limit)
            || (flags & JOB_MEMORY != 0 && total > u128::from(job_limit))
        {
            return Err(ERROR_NOT_ENOUGH_QUOTA);
        }
        data.flags = flags;
        data.process_memory_limit = if flags & PROCESS_MEMORY != 0 {
            process_limit
        } else {
            0
        };
        data.job_memory_limit = if flags & JOB_MEMORY != 0 {
            job_limit
        } else {
            0
        };
    }
    data.active_limit = if flags & ACTIVE_PROCESS != 0 {
        active
    } else {
        0
    };
    Ok(())
}

fn query_information(job: &Job, class: u32) -> Option<Vec<u8>> {
    let mut data = job.0.lock().expect("guest job");
    data.prune_members();
    if class == 1 {
        let mut buffer = vec![0; BASIC_ACCOUNTING_SIZE];
        let ticks = data.instructions.min(i64::MAX as u64);
        buffer[0..8].copy_from_slice(&ticks.to_le_bytes());
        buffer[16..24].copy_from_slice(&ticks.to_le_bytes());
        buffer[36..40].copy_from_slice(&data.total_processes.to_le_bytes());
        buffer[40..44].copy_from_slice(&(data.members.len() as u32).to_le_bytes());
        buffer[44..48].copy_from_slice(&data.limit_terminations.to_le_bytes());
        return Some(buffer);
    }
    let mut buffer = vec![0; limit_size(class)?];
    buffer[16..20].copy_from_slice(&data.flags.to_le_bytes());
    buffer[40..44].copy_from_slice(&data.active_limit.to_le_bytes());
    if class == 9 {
        buffer[112..120].copy_from_slice(&data.process_memory_limit.to_le_bytes());
        buffer[120..128].copy_from_slice(&data.job_memory_limit.to_le_bytes());
        buffer[128..136].copy_from_slice(&data.peak_process_memory.to_le_bytes());
        buffer[136..144].copy_from_slice(&data.peak_job_memory.to_le_bytes());
    }
    Some(buffer)
}

pub(super) fn create_job_object(
    context: &mut ServiceContext<'_>,
    attributes: u64,
    name: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    if attributes != 0 {
        return context.state.fail(context.teb, ERROR_NOT_SUPPORTED, 0);
    }
    create_or_open(
        context.state,
        context.memory,
        context.teb,
        name,
        wide,
        true,
        ALL_ACCESS,
    )
}

pub(super) fn open_job_object(
    context: &mut ServiceContext<'_>,
    access: u32,
    inherit: u64,
    name: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    if inherit != 0 {
        return context.state.fail(context.teb, ERROR_NOT_SUPPORTED, 0);
    }
    create_or_open(
        context.state,
        context.memory,
        context.teb,
        name,
        wide,
        false,
        access,
    )
}

pub(super) fn assign_process_to_job_object(
    context: &mut ServiceContext<'_>,
    job: u64,
    process: u64,
) -> Result<u64, ExitReason> {
    let state = context.state;
    let teb = context.teb;
    state
        .job_process
        .record_memory_usage(context.memory.usage().0);
    let job = match get_job(state, job, ASSIGN_PROCESS) {
        Ok(job) => job,
        Err(error) => return state.fail(teb, error, 0),
    };
    let Some(process) = state.job_process(process) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    };
    // Direct service dispatch also needs the allocator guard; scheduled
    // guest runs already attach it on entry.
    if Arc::ptr_eq(&process, &state.job_process)
        && !context.memory.attach_job_process(Arc::clone(&process))
    {
        return state.fail(teb, ERROR_NOT_ENOUGH_QUOTA, 0);
    }
    match job.assign(&process) {
        Ok(()) => Ok(1),
        Err(error) => {
            state.reap_requested_processes();
            state.fail(teb, error, 0)
        }
    }
}

pub(super) fn is_process_in_job(
    context: &mut ServiceContext<'_>,
    process: u64,
    job: u64,
    result: u64,
) -> Result<u64, ExitReason> {
    let state = context.state;
    let teb = context.teb;
    let Some(process) = state.job_process(process) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    };
    let membership = process.job();
    let belongs = if job == 0 {
        membership.is_some()
    } else {
        let job = match get_job(state, job, QUERY) {
            Ok(job) => job,
            Err(error) => return state.fail(teb, error, 0),
        };
        membership.is_some_and(|member| Arc::ptr_eq(&member, &job))
    };
    if result == 0
        || context
            .memory
            .write_u32(result, u32::from(belongs))
            .is_err()
    {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    Ok(1)
}

pub(super) fn set_information_job_object(
    context: &mut ServiceContext<'_>,
    job: u64,
    class: u32,
    buffer: u64,
    length: u32,
) -> Result<u64, ExitReason> {
    let state = context.state;
    let teb = context.teb;
    state
        .job_process
        .record_memory_usage(context.memory.usage().0);
    let job = match get_job(state, job, SET_ATTRIBUTES) {
        Ok(job) => job,
        Err(error) => return state.fail(teb, error, 0),
    };
    let Some(size) = limit_size(class) else {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    };
    if length as usize != size {
        return state.fail(teb, ERROR_BAD_LENGTH, 0);
    }
    let mut bytes = vec![0; size];
    if buffer == 0 || context.memory.read_bytes(buffer, &mut bytes).is_err() {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    match set_information(&job, class, &bytes) {
        Ok(()) => Ok(1),
        Err(error) => state.fail(teb, error, 0),
    }
}

pub(super) fn query_information_job_object(
    context: &mut ServiceContext<'_>,
    job: u64,
    class: u32,
    buffer: u64,
    length: u32,
    return_length: u64,
) -> Result<u64, ExitReason> {
    let state = context.state;
    let teb = context.teb;
    state
        .job_process
        .record_memory_usage(context.memory.usage().0);
    let job = if job == 0 {
        state
            .job_process(u64::MAX)
            .and_then(|process| process.job())
            .ok_or(ERROR_INVALID_HANDLE)
    } else {
        get_job(state, job, QUERY)
    };
    let job = match job {
        Ok(job) => job,
        Err(error) => return state.fail(teb, error, 0),
    };
    let Some(bytes) = query_information(&job, class) else {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    };
    if (length as usize) < bytes.len() {
        return state.fail(teb, ERROR_BAD_LENGTH, 0);
    }
    let memory = &mut context.memory;
    if buffer == 0
        || memory.check_write(buffer, bytes.len()).is_err()
        || (return_length != 0 && memory.check_write(return_length, 4).is_err())
    {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    if memory.write_bytes(buffer, &bytes).is_err()
        || (return_length != 0 && memory.write_u32(return_length, bytes.len() as u32).is_err())
    {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    Ok(1)
}

pub(super) fn terminate_job_object(
    context: &mut ServiceContext<'_>,
    job: u64,
    code: u32,
) -> Result<u64, ExitReason> {
    let state = context.state;
    let job = match get_job(state, job, TERMINATE) {
        Ok(job) => job,
        Err(error) => return state.fail(context.teb, error, 0),
    };
    Job::terminate_members(&job.0.lock().expect("guest job"), code);
    state.reap_requested_processes();
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_limits(job: &Job, flags: u32, active: u32) -> Result<(), u32> {
        let mut limits = [0; EXTENDED_LIMIT_SIZE];
        limits[16..20].copy_from_slice(&flags.to_le_bytes());
        limits[40..44].copy_from_slice(&active.to_le_bytes());
        set_information(job, 9, &limits)
    }

    #[test]
    fn kill_on_close_waits_for_all_guest_handle_references() {
        let job = Arc::new(Job::default());
        let first = JobHandle::new(job.clone());
        let duplicate = first.clone();
        let process = Arc::new(Process::new());
        set_limits(&job, KILL_ON_JOB_CLOSE, 0).unwrap();
        job.assign(&process).unwrap();
        drop(first);
        assert_eq!(process.requested_exit(), None);
        drop(duplicate);
        assert_eq!(process.requested_exit(), Some(ERROR_PROCESS_ABORTED));
        process.finish();
        assert!(job.0.lock().unwrap().members.is_empty());
    }

    #[test]
    fn active_limit_and_accounting_follow_process_lifecycle() {
        let job = Arc::new(Job::default());
        let first = Arc::new(Process::new());
        let excess = Arc::new(Process::new());
        set_limits(&job, ACTIVE_PROCESS, 1).unwrap();
        job.assign(&first).unwrap();
        first.record_instructions(37);
        assert_eq!(job.assign(&excess), Err(ERROR_ACCESS_DENIED));
        assert_eq!(excess.requested_exit(), Some(ERROR_NOT_ENOUGH_QUOTA));
        let accounting = query_information(&job, 1).unwrap();
        assert_eq!(&accounting[0..8], &37_u64.to_le_bytes());
        assert_eq!(&accounting[36..40], &2_u32.to_le_bytes());
        assert_eq!(&accounting[40..44], &1_u32.to_le_bytes());
        assert_eq!(&accounting[44..48], &1_u32.to_le_bytes());
        first.finish();
        // Scheduler accounting arrives after the exit service returns.
        first.record_instructions(7);
        let accounting = query_information(&job, 1).unwrap();
        assert_eq!(&accounting[0..8], &44_u64.to_le_bytes());
        assert_eq!(&accounting[40..44], &0_u32.to_le_bytes());
        let weak_job = Arc::downgrade(&job);
        drop(job);
        assert!(weak_job.upgrade().is_none());
    }

    #[test]
    fn invalid_memory_limits_do_not_mutate_existing_limits() {
        let job = Job::default();
        set_limits(&job, ACTIVE_PROCESS, 3).unwrap();
        assert_eq!(
            set_limits(&job, PROCESS_MEMORY, 0),
            Err(ERROR_INVALID_PARAMETER)
        );
        let limits = query_information(&job, 9).unwrap();
        assert_eq!(&limits[16..20], &ACTIVE_PROCESS.to_le_bytes());
        assert_eq!(&limits[40..44], &3_u32.to_le_bytes());
    }

    fn set_memory_limits(job: &Job, process: u64, total: u64) -> Result<(), u32> {
        let mut limits = [0; EXTENDED_LIMIT_SIZE];
        limits[16..20].copy_from_slice(&(PROCESS_MEMORY | JOB_MEMORY).to_le_bytes());
        limits[112..120].copy_from_slice(&process.to_le_bytes());
        limits[120..128].copy_from_slice(&total.to_le_bytes());
        set_information(job, 9, &limits)
    }

    #[test]
    fn memory_limits_measure_admission_growth_and_peaks() {
        let job = Arc::new(Job::default());
        let first = Arc::new(Process::new());
        let second = Arc::new(Process::new());
        let oversized = Arc::new(Process::new());
        first.record_memory_usage(400);
        second.record_memory_usage(200);
        oversized.record_memory_usage(501);
        set_memory_limits(&job, 500, 700).unwrap();
        job.assign(&first).unwrap();
        job.assign(&second).unwrap();
        assert_eq!(job.assign(&oversized), Err(ERROR_NOT_ENOUGH_QUOTA));
        assert!(first.allows_memory_growth(400, 100));
        assert!(!first.allows_memory_growth(400, 101));
        first.record_memory_usage(500);
        assert!(!second.allows_memory_growth(200, 1));
        assert_eq!(
            set_memory_limits(&job, 499, 700),
            Err(ERROR_NOT_ENOUGH_QUOTA)
        );
        assert_eq!(
            set_memory_limits(&job, 500, 699),
            Err(ERROR_NOT_ENOUGH_QUOTA)
        );
        let limits = query_information(&job, 9).unwrap();
        assert_eq!(&limits[112..120], &500_u64.to_le_bytes());
        assert_eq!(&limits[120..128], &700_u64.to_le_bytes());
        assert_eq!(&limits[128..136], &500_u64.to_le_bytes());
        assert_eq!(&limits[136..144], &700_u64.to_le_bytes());
        first.finish();
        assert!(second.allows_memory_growth(200, 300));
        assert!(!second.allows_memory_growth(u64::MAX, 1));
        second.record_memory_usage(100);
        set_memory_limits(&job, 100, 100).unwrap();
        let limits = query_information(&job, 9).unwrap();
        assert_eq!(&limits[128..136], &500_u64.to_le_bytes());
        assert_eq!(&limits[136..144], &700_u64.to_le_bytes());
    }
}
