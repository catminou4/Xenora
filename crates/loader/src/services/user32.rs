// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic USER32 windows, posted messages, timers and message retrieval.

use super::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, ServicesState};
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use paint::WM_PAINT;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

mod geometry;
pub(crate) mod paint;
mod properties;
mod timers;
mod windows;
mod phoenix_hooks;

pub(super) use windows::WindowState;

const MODULE: &str = "user32.dll";
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_THREAD_ID: u32 = 1444;
const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;
const MAX_POSTED_MESSAGES: usize = 10_000;
const MSG_SIZE: usize = 48;
const WM_CLOSE: u32 = 0x0010;
const WM_USER: u32 = 0x0400;
const WM_APP_LAST: u32 = 0xbfff;
const WM_QUIT: u32 = 0x0012;
const WM_TIMER: u32 = 0x0113;
const PM_REMOVE: u32 = 0x0001;
const PM_NOYIELD: u32 = 0x0002;
// WinUser.h defines the category selectors as QS flags in the high word.
const QS_POSTMESSAGE: u32 = 0x0008;
const QS_TIMER: u32 = 0x0010;
const QS_HOTKEY: u32 = 0x0080;
const PM_QS_POSTMESSAGE: u32 = (QS_POSTMESSAGE | QS_TIMER | QS_HOTKEY) << 16;
const PM_QS_INPUT: u32 = 0x1c07_0000;
const PM_QS_PAINT: u32 = 0x0020_0000;
const PM_QS_SENDMESSAGE: u32 = 0x0040_0000;
const PM_QUEUE_CATEGORIES: u32 = PM_QS_POSTMESSAGE | PM_QS_INPUT | PM_QS_PAINT | PM_QS_SENDMESSAGE;

#[derive(Clone, Copy)]
struct PostedMessage {
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: u64,
    time: u32,
}

impl PostedMessage {
    /// `PostQuitMessage` records a flag, not a queued record. The synthetic
    /// `WM_QUIT` is produced once the queue has no other matching message,
    /// carries the exit code in `wParam` and has no window.
    fn quit(exit_code: u32, time: u32) -> Self {
        Self {
            hwnd: 0,
            message: WM_QUIT,
            wparam: u64::from(exit_code),
            lparam: 0,
            time,
        }
    }

    fn encode(&self) -> [u8; MSG_SIZE] {
        // The x64 MSG has an eight-byte HWND, alignment padding after the
        // message, two pointer-sized parameters, a timestamp and a POINT.
        // Thread messages have a zero HWND. There is no host cursor.
        let mut bytes = [0; MSG_SIZE];
        bytes[..8].copy_from_slice(&self.hwnd.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.message.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.wparam.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.lparam.to_le_bytes());
        bytes[32..36].copy_from_slice(&self.time.to_le_bytes());
        bytes
    }

    fn matches(&self, window_filter: u64, minimum: u32, maximum: u32) -> bool {
        let matches_window = match window_filter {
            0 => true,
            u64::MAX => self.hwnd == 0,
            hwnd => self.hwnd == hwnd,
        };
        matches_window
            && (self.message == WM_QUIT
                || (minimum == 0 && maximum == 0)
                || (minimum..=maximum).contains(&self.message))
    }
}

type MessageQueues = BTreeMap<u32, VecDeque<PostedMessage>>;

/// Per-thread queues, the quit flags set by `PostQuitMessage`, and the timers
/// that synthesize `WM_TIMER` records from the deterministic guest clock.
#[derive(Default)]
pub(super) struct MessageState {
    queues: MessageQueues,
    quit: BTreeMap<u32, u32>,
    timers: BTreeMap<timers::TimerKey, timers::Timer>,
    next_timer_id: u64,
}

/// A message selected for retrieval, before the caller's buffer is written.
/// Nothing is consumed until that write succeeds.
enum Found {
    Queued(usize),
    Quit(u32),
    Paint(u64),
}

fn discard_window_messages(queues: &mut MessageQueues, hwnd: u64) {
    for queue in queues.values_mut() {
        queue.retain(|message| message.hwnd != hwnd);
    }
}

fn prune_message_queues(state: &ServicesState, messages: &mut MessageState) {
    let threads = state.threads.lock().expect("guest thread table");
    let live = |id: &u32| {
        if state.hooks.is_attached() {
            threads.threads.contains_key(id)
        } else {
            *id == state.thread_id
        }
    };
    messages.queues.retain(|id, _| live(id));
    messages.quit.retain(|id, _| live(id));
    messages.timers.retain(|key, _| live(&key.0));
}

/// Select posted messages first, followed by pending window paint and due
/// timers. WM_PAINT remains pending until its update region is validated.
fn find_message(
    state: &ServicesState,
    windows: &WindowState,
    messages: &mut MessageState,
    thread: u32,
    filter: (u64, u32, u32),
    categories: u32,
) -> Option<Found> {
    let (window_filter, minimum, maximum) = filter;
    let queue = messages.queues.entry(thread).or_default();
    if (categories == 0 || categories & QS_POSTMESSAGE != 0)
        && let Some(index) = queue.iter().position(|message| {
            message.message != WM_TIMER && message.matches(window_filter, minimum, maximum)
        })
    {
        return Some(Found::Queued(index));
    }
    if (categories == 0 || categories & (PM_QS_PAINT >> 16) != 0)
        && let Some(hwnd) = windows.find_paint(thread, |hwnd| {
            paint_message(hwnd, state).matches(window_filter, minimum, maximum)
        })
    {
        return Some(Found::Paint(hwnd));
    }
    if categories == 0 || categories & QS_TIMER != 0 {
        // Materialize only when retrieval reaches the timer priority.
        // A paint-only peek must not advance the timer schedule.
        timers::materialize(state, messages, thread);
        let queue = messages.queues.entry(thread).or_default();
        if let Some(index) = queue.iter().position(|message| {
            message.message == WM_TIMER && message.matches(window_filter, minimum, maximum)
        }) {
            return Some(Found::Queued(index));
        }
    }
    if categories == 0 || categories & QS_POSTMESSAGE != 0 {
        messages.quit.get(&thread).map(|code| Found::Quit(*code))
    } else {
        None
    }
}

fn paint_message(hwnd: u64, state: &ServicesState) -> PostedMessage {
    PostedMessage {
        hwnd,
        message: WM_PAINT,
        wparam: 0,
        lparam: 0,
        time: state.uptime_millis() as u32,
    }
}

fn found_message(
    messages: &MessageState,
    thread: u32,
    found: &Found,
    state: &ServicesState,
) -> PostedMessage {
    match found {
        Found::Queued(index) => messages.queues[&thread][*index],
        Found::Quit(code) => PostedMessage::quit(*code, state.uptime_millis() as u32),
        Found::Paint(hwnd) => paint_message(*hwnd, state),
    }
}

fn consume_found(
    windows: &mut WindowState,
    messages: &mut MessageState,
    thread: u32,
    found: &Found,
) {
    match found {
        Found::Queued(index) => {
            messages.queues.entry(thread).or_default().remove(*index);
        }
        Found::Quit(_) => {
            messages.quit.remove(&thread);
        }
        Found::Paint(hwnd) => {
            if let Some(window) = windows.get_mut(*hwnd) {
                window.paint.internal = false;
            }
        }
    }
}

/// Shared validation of the message filter of the retrieval entry points.
/// `failure` is the value the caller returns on an error. A peek reports an
/// unusable window filter as an empty result, exactly as before; GetMessage
/// reports `ERROR_INVALID_WINDOW_HANDLE` and -1.
fn validate_retrieval(
    state: &ServicesState,
    windows: &Arc<Mutex<windows::WindowState>>,
    teb: u64,
    filter: (u64, u32, u32),
    failure: u64,
    window_error: Option<u32>,
) -> Result<u32, Result<u64, ExitReason>> {
    let (window_filter, minimum, maximum) = filter;
    let id = state.thread_id_of(teb);
    if !matches!(window_filter, 0 | u64::MAX)
        && windows
            .lock()
            .expect("guest window state")
            .owner_of(window_filter)
            != Some(id)
    {
        return Err(match window_error {
            Some(error) => state.fail(teb, error, failure),
            None => Ok(failure),
        });
    }
    if minimum > u16::MAX as u32 || maximum > u16::MAX as u32 {
        return Err(state.fail(teb, ERROR_INVALID_PARAMETER, failure));
    }
    Ok(id)
}

fn phoenix_peek_message(
    state: &ServicesState,
    windows: &Arc<Mutex<windows::WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
    args: &crate::imports::Win64Args,
    teb: u64,
    memory: &mut crate::memory::GuestMemory,
) -> Result<u64, ExitReason> {
        let id = state.thread_id_of(teb);
        if !matches!(args.rdx, 0 | u64::MAX)
            && windows
                .lock()
                .expect("guest window state")
                .owner_of(args.rdx)
                != Some(id)
        {
            return Ok(0);
        }
        let minimum = args.r8 as u32;
        let maximum = args.r9 as u32;
        let flags = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
        if minimum > u16::MAX as u32
            || maximum > u16::MAX as u32
            || flags & !(PM_REMOVE | PM_NOYIELD | PM_QUEUE_CATEGORIES) != 0
        {
            return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
        }

        let mut queues = queues.lock().expect("guest message queues");
        prune_message_queues(&state, &mut queues);
        let queue = queues.entry(id).or_default();
        // The synthetic queue contains only posts. An empty peek still
        // establishes the queue for a later PostThreadMessage call.
        let categories = flags >> 16;
        if categories != 0 && categories & QS_POSTMESSAGE == 0 {
            return Ok(0);
        }
        let Some(index) = queue
            .iter()
            .position(|message| message.matches(args.rdx, minimum, maximum))
        else {
            return Ok(0);
        };
        let output = args.rcx;
        if output == 0
            || !memory.can_write(output, MSG_SIZE)
            || memory.write_bytes(output, &queue[index].encode()).is_err()
        {
            return state.fail(teb, ERROR_NOACCESS, 0);
        }
        if flags & PM_REMOVE != 0 {
            queue.remove(index);
        }
        Ok(1)
}

fn register_message_queues(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<windows::WindowState>>,
    messages: &Arc<Mutex<MessageState>>,
) {
    for symbol in ["PeekMessageA", "PeekMessageW"] {
        let windows = Arc::clone(windows);
        let messages = Arc::clone(messages);
        let state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let flags = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
                if flags & !(PM_REMOVE | PM_NOYIELD | PM_QUEUE_CATEGORIES) != 0 {
                    return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                let id = match validate_retrieval(
                    &state,
                    &windows,
                    teb,
                    (args.rdx, args.r8 as u32, args.r9 as u32),
                    0,
                    None,
                ) {
                    Ok(id) => id,
                    Err(result) => return result,
                };

                let mut windows = windows.lock().expect("guest windows");
                let mut messages = messages.lock().expect("guest message queues");
                prune_message_queues(&state, &mut messages);
                // The synthetic queue contains posts, quit flags and timers.
                // An empty peek still establishes the queue for a later
                // PostThreadMessage call, even when its category selection
                // excludes posted messages.
                messages.queues.entry(id).or_default();
                let categories = flags >> 16;
                let Some(found) = find_message(
                    &state,
                    &windows,
                    &mut messages,
                    id,
                    (args.rdx, args.r8 as u32, args.r9 as u32),
                    categories,
                ) else {
                    return Ok(0);
                };
                let output = args.rcx;
                let record = found_message(&messages, id, &found, &state);
                if output == 0
                    || !memory.can_write(output, MSG_SIZE)
                    || memory.write_bytes(output, &record.encode()).is_err()
                {
                    return state.fail(teb, ERROR_NOACCESS, 0);
                }
                if flags & PM_REMOVE != 0 {
                    consume_found(&mut windows, &mut messages, id, &found);
                }
                Ok(1)
    queues: &Arc<Mutex<MessageQueues>>,
    hooks: &phoenix_hooks::Shared,
) {
    for symbol in ["PeekMessageA", "PeekMessageW"] {
        let direct_windows=Arc::clone(windows);
        let direct_queues=Arc::clone(queues);
        let direct_state=Arc::clone(state);
        let direct_hooks=Arc::clone(hooks);
        let windows=Arc::clone(windows);
        let queues=Arc::clone(queues);
        let state=Arc::clone(state);
        let hooks=Arc::clone(hooks);
        registry.register_callback_task_with_handler(
            MODULE,symbol,ServiceStatus::Partial,
            move |args,cpu,memory| {
                if direct_hooks.lock().expect("guest hooks").has_hooks(direct_state.thread_id_of(cpu.gs_base)) {
                    return Err(ExitReason::IllegalInstruction(0xfe));
                }
                phoenix_peek_message(&direct_state,&direct_windows,&direct_queues,args,cpu.gs_base,memory)
            },
            move |args,teb,memory,_| {
                let flags=args.get(4,memory).map_err(ExitReason::MemoryFault)? as u32;
                let found=phoenix_peek_message(&state,&windows,&queues,args,teb,memory)?;
                if found==0 {return Ok(crate::imports::CallbackStart::Return(0));}
                phoenix_hooks::begin(&hooks,teb,state.thread_id_of(teb),u64::from(flags & PM_REMOVE),args.rcx)
            },
        );
    }

    // GetMessage removes what it returns, answers 0 for WM_QUIT and -1 for an
    // invalid argument. With no message ready it parks the calling thread in
    // the cooperative scheduler; the wait slot carries the next timer expiry
    // so an idle machine advances the deterministic clock instead of
    // deadlocking. Without a scheduler there is no way to block honestly.
    for symbol in ["GetMessageA", "GetMessageW"] {
        let windows = Arc::clone(windows);
        let messages = Arc::clone(messages);
        let state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let id = match validate_retrieval(
                    &state,
                    &windows,
                    teb,
                    (args.rdx, args.r8 as u32, args.r9 as u32),
                    u64::MAX,
                    Some(ERROR_INVALID_WINDOW_HANDLE),
                ) {
                    Ok(id) => id,
                    Err(result) => return result,
                };
                if args.rcx == 0 || !memory.can_write(args.rcx, MSG_SIZE) {
                    return state.fail(teb, ERROR_NOACCESS, u64::MAX);
                }
                // A pending wait slot here belongs to this call: the thread
                // was blocked in GetMessage and is being retried.
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .remove(&teb);
                let mut windows = windows.lock().expect("guest windows");
                let mut messages = messages.lock().expect("guest message queues");
                prune_message_queues(&state, &mut messages);
                if let Some(found) = find_message(
                    &state,
                    &windows,
                    &mut messages,
                    id,
                    (args.rdx, args.r8 as u32, args.r9 as u32),
                    0,
                ) {
                    let record = found_message(&messages, id, &found, &state);
                    let quit = record.message == WM_QUIT;
                    if memory.write_bytes(args.rcx, &record.encode()).is_err() {
                        return state.fail(teb, ERROR_NOACCESS, u64::MAX);
                    }
                    consume_found(&mut windows, &mut messages, id, &found);
                    return Ok(if quit { 0 } else { 1 });
                }
                if !state.hooks.is_attached() {
                    return state.fail(teb, ERROR_NOT_SUPPORTED, u64::MAX);
                }
                let deadline = timers::next_deadline(&messages, id);
                drop(messages);
                drop(windows);
                state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .waits
                    .insert(teb, super::threads::Pending::Sleep(deadline));
                Err(ExitReason::GuestBlocked)
            },
        );
    }

    let quit_state = Arc::clone(state);
    let quit_messages = Arc::clone(messages);
    registry.register_with_status(
        MODULE,
        "PostQuitMessage",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            // The documented return type is void; the value is not observed.
            let id = quit_state.thread_id_of(cpu.gs_base);
            let mut messages = quit_messages.lock().expect("guest message queues");
            prune_message_queues(&quit_state, &mut messages);
            messages.quit.insert(id, args.rcx as u32);
            Ok(0)
        },
    );

    for symbol in ["PostThreadMessageA", "PostThreadMessageW"] {
        let messages = Arc::clone(messages);
        let state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, _| {
                let mut messages = messages.lock().expect("guest message queues");
                prune_message_queues(&state, &mut messages);
                let Some(queue) = messages.queues.get_mut(&(args.rcx as u32)) else {
                    return state.fail(cpu.gs_base, ERROR_INVALID_THREAD_ID, 0);
                };
                if queue.len() >= MAX_POSTED_MESSAGES {
                    return state.fail(cpu.gs_base, ERROR_NOT_ENOUGH_QUOTA, 0);
                }
                queue.push_back(PostedMessage {
                    hwnd: 0,
                    message: args.rdx as u32,
                    wparam: args.r8,
                    lparam: args.r9,
                    time: state.uptime_millis() as u32,
                });
                Ok(1)
            },
        );
    }

    for symbol in ["PostMessageA", "PostMessageW"] {
        let windows = Arc::clone(windows);
        let messages = Arc::clone(messages);
        let state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, _| {
                // A flat synthetic window can receive WM_CLOSE and application-
                // defined messages. There is no broadcasting or host input.
                let message = args.rdx as u32;
                if matches!(args.rcx, 0 | 0xffff) {
                    return state.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
                }
                if message != WM_CLOSE && !(WM_USER..=WM_APP_LAST).contains(&message) {
                    return state.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
                }
                // Keep ownership validation and insertion ordered with destruction.
                let windows = windows.lock().expect("guest window state");
                let Some(owner) = windows.owner_of(args.rcx) else {
                    return state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0);
                };
                let mut messages = messages.lock().expect("guest message queues");
                prune_message_queues(&state, &mut messages);
                let owner_alive = if owner == state.thread_id {
                    state.main_thread_alive()
                } else {
                    state.worker_object(owner).is_some()
                };
                if !owner_alive {
                    return state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0);
                }
                let queue = messages.queues.entry(owner).or_default();
                if queue.len() >= MAX_POSTED_MESSAGES {
                    return state.fail(cpu.gs_base, ERROR_NOT_ENOUGH_QUOTA, 0);
                }
                queue.push_back(PostedMessage {
                    hwnd: args.rcx,
                    message,
                    wparam: args.r8,
                    lparam: args.r9,
                    time: state.uptime_millis() as u32,
                });
                Ok(1)
            },
        );
    }

    timers::register(registry, state, windows, messages);
}

/// Post a driver-generated multimedia notification to an existing guest
/// window or thread message queue. Unlike guest PostMessage, these are the
/// documented system-defined waveform completion messages.
pub(super) fn post_multimedia(
    state: &ServicesState,
    target: u64,
    window: bool,
    message: u32,
    handle: u64,
    header: u64,
) -> bool {
    if !(0x03bb..=0x03c0).contains(&message) || target == 0 {
        return false;
    }
    let windows = state.user32_windows.lock().expect("guest window state");
    let owner = if window {
        windows.owner_of(target)
    } else {
        u32::try_from(target).ok()
    };
    let Some(owner) = owner else { return false };
    let mut messages = state.user32_messages.lock().expect("guest message queues");
    prune_message_queues(state, &mut messages);
    let owner_alive = if owner == state.thread_id {
        state.main_thread_alive()
    } else {
        state.worker_object(owner).is_some()
    };
    if !owner_alive {
        return false;
    }
    let queue = if window {
        messages.queues.entry(owner).or_default()
    } else {
        let Some(queue) = messages.queues.get_mut(&owner) else {
            return false;
        };
        queue
    };
    if queue.len() >= MAX_POSTED_MESSAGES {
        return false;
    }
    queue.push_back(PostedMessage {
        hwnd: if window { target } else { 0 },
        message,
        wparam: handle,
        lparam: header,
        time: state.uptime_millis() as u32,
    });
    state.hooks.signal();
    true
}

pub(super) fn dxgi_client_extent(state: &ServicesState, hwnd: u64) -> Option<[u32; 2]> {
    let windows = state.user32_windows.lock().expect("guest window state");
    windows.live_window(hwnd).map(geometry::dxgi_client_extent)
}

pub(super) fn dxgi_resize_client(
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    extent: [u32; 2],
) -> Result<Option<(u64, [u64; 4])>, u32> {
    geometry::dxgi_resize_client(state, teb, hwnd, extent)
}

pub(super) fn dxgi_primary_monitor() -> u64 {
    geometry::PRIMARY_MONITOR
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let windows = Arc::clone(&state.user32_windows);
    let messages = Arc::clone(&state.user32_messages);
    register_message_queues(registry, state, &windows, &messages);
    windows::register(registry, state, &windows, &messages);
    properties::register(registry, state, &windows);
    geometry::register(registry, state, &windows, &messages);
    let windows = Arc::clone(&state.windows);
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let hooks=phoenix_hooks::register(registry,state);
    register_message_queues(registry, state, &windows, &queues, &hooks);
    windows::register(registry, state, &windows, &queues);

    // Ordinary messages do not produce characters. The headless model has
    // no keyboard layout with which to translate virtual-key messages.
    let translate_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "TranslateMessage",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let mut message = [0; MSG_SIZE];
            if args.rcx == 0 || memory.read_bytes(args.rcx, &mut message).is_err() {
                return translate_state.fail(cpu.gs_base, ERROR_NOACCESS, 0);
            }
            let id = u32::from_le_bytes(message[8..12].try_into().unwrap());
            if matches!(id, 0x0100 | 0x0101 | 0x0104 | 0x0105) {
                return translate_state.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0);
            }
            Ok(0)
        },
    );

    // This subset of MsgWaitForMultipleObjects observes kernel objects only.
    // It does not wake for posted thread messages; guests poll them with PeekMessage.
    let wait_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "MsgWaitForMultipleObjects",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            use super::events::{WAIT_FAILED, resume_wait, wait_for_objects};
            use super::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
            use crate::cpu::ExitReason;
            if let Some(result) = resume_wait(&wait_state, cpu.gs_base) {
                return result;
            }
            let count = args.rcx as u32;
            let address = args.rdx;
            let timeout = args.r8 as u32;
            let _wake_mask = args.r9 as u32;
            let flags = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
            const MWMO_WAITALL: u32 = 1;
            const MWMO_ALERTABLE: u32 = 2;
            const MWMO_INPUTAVAILABLE: u32 = 4;
            if flags & !(MWMO_WAITALL | MWMO_ALERTABLE | MWMO_INPUTAVAILABLE) != 0 {
                return wait_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, WAIT_FAILED);
            }
            if flags & MWMO_ALERTABLE != 0 {
                return wait_state.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, WAIT_FAILED);
            }
            if !(1..=64).contains(&count) || address == 0 {
                return wait_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, WAIT_FAILED);
            }
            let mut handles = [0; 64];
            let handles = &mut handles[..count as usize];
            for (index, handle) in handles.iter_mut().enumerate() {
                let slot = address
                    .checked_add(index as u64 * 8)
                    .ok_or(ExitReason::MemoryFault(
                        crate::memory::MemoryError::Overflow,
                    ))?;
                *handle = memory.read_u64(slot).map_err(ExitReason::MemoryFault)?;
            }
            wait_for_objects(
                &wait_state,
                cpu.gs_base,
                handles,
                flags & MWMO_WAITALL != 0,
                timeout,
            )
        },
    );

    for (module, symbols) in [
        (
            "ext-ms-win-rtcore-ntuser-window-ansi-l1-1-0.dll",
            &["RegisterClassExA", "CreateWindowExA", "DefWindowProcA"][..],
        ),
        (
            "ext-ms-win-rtcore-ntuser-window-l1-1-0.dll",
            &["ShowWindow"],
        ),
        (
            "ext-ms-win-rtcore-ntuser-message-ansi-l1-1-0.dll",
            &["DispatchMessageA", "PeekMessageA"],
        ),
        (
            "ext-ms-win-rtcore-ntuser-message-l1-1-0.dll",
            &["TranslateMessage"],
        ),
    ] {
        for symbol in symbols {
            registry.alias(module, MODULE, symbol);
        }
    }
}

#[cfg(test)]
#[test]
fn a_new_thread_message_queue_is_empty() {
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    register(&mut registry, &state);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    for (symbol, expected) in [
        ("PeekMessageW", 0),
        ("TranslateMessage", 0),
        ("IsWindowVisible", 0),
        ("IsIconic", 0),
    ] {
        let mut cpu = CpuState::default();
        if matches!(symbol, "PeekMessageW" | "TranslateMessage") {
            cpu.set(Register::Rcx, 0x1300);
        }
        if symbol == "PeekMessageW" {
            cpu.set(Register::Rsp, 0x2000);
            memory.write_u64(0x2028, u64::from(PM_QS_INPUT)).unwrap();
        }
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.to_owned()))
            .unwrap();
        assert_eq!(
            (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, &mut memory).unwrap(),
            expected,
            "{symbol} answers honestly for a windowless machine"
        );
    }

    // An empty category selection still created the current thread's queue.
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, u64::from(state.thread_id));
    cpu.set(Register::Rdx, u64::from(WM_USER));
    let post = registry
        .resolve(MODULE, &ImportName::Name("PostThreadMessageA".to_owned()))
        .unwrap();
    assert_eq!(
        (post.handler)(&Win64Args::new(&cpu), &mut cpu, &mut memory).unwrap(),
        1
    );

    // MsgWaitForMultipleObjects: invalid counts and handles fail honestly,
    // and the wait machinery serves the object half of the contract.
    {
        let wait = registry
            .resolve(
                MODULE,
                &ImportName::Name("MsgWaitForMultipleObjects".to_owned()),
            )
            .unwrap();
        let call_wait = |memory: &mut GuestMemory, args: &[u64]| {
            let mut cpu = CpuState::default();
            for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
                .into_iter()
                .zip(args)
            {
                cpu.set(reg, value);
            }
            cpu.set(Register::Rsp, 0x2000);
            for (index, &value) in args.iter().enumerate().skip(4) {
                memory
                    .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                    .unwrap();
            }
            (wait.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
        };
        memory.write_u64(0x1300, 0xDEAD).unwrap();
        // A count of zero or beyond 64 is invalid, whatever the handles say.
        assert_eq!(
            call_wait(&mut memory, &[0, 0x1300, 0, 0, 0]),
            u32::MAX as u64
        );
        assert_eq!(
            call_wait(&mut memory, &[65, 0x1300, 0, 0, 0]),
            u32::MAX as u64
        );
        // A handle the kernel does not know is WAIT_FAILED.
        assert_eq!(
            call_wait(&mut memory, &[1, 0x1300, 0, 0, 0]),
            u32::MAX as u64
        );
        // Unknown flags are invalid; the alertable form is honestly refused.
        assert_eq!(
            call_wait(&mut memory, &[1, 0x1300, 0, 0, 8]),
            u32::MAX as u64
        );
        assert_eq!(
            call_wait(&mut memory, &[1, 0x1300, 0, 0, 2]),
            u32::MAX as u64
        );
    }
}

#[cfg(test)]
#[test]
fn synthetic_window_filters_and_destruction_preserve_thread_messages() {
    let posted = |hwnd, message| PostedMessage {
        hwnd,
        message,
        wparam: 0,
        lparam: 0,
        time: 0,
    };
    let window = 0x1234;
    let record = posted(window, WM_USER);
    assert!(record.matches(0, WM_USER, WM_USER));
    assert!(record.matches(window, WM_USER, WM_USER));
    assert!(!record.matches(u64::MAX, 0, 0));
    assert!(!record.matches(window + 1, 0, 0));
    assert!(!record.matches(window, WM_CLOSE, WM_CLOSE));

    let quit = posted(0, WM_QUIT);
    assert!(quit.matches(0, WM_USER, WM_USER));
    assert!(quit.matches(u64::MAX, WM_USER, WM_USER));
    assert!(!quit.matches(window, 0, 0));

    let mut queues = MessageQueues::from([(1, VecDeque::from([record, quit]))]);
    discard_window_messages(&mut queues, window);
    assert_eq!(queues[&1].len(), 1);
    assert_eq!(queues[&1][0].message, WM_QUIT);
}
