// SPDX-License-Identifier: GPL-3.0-or-later

//! Synchronous and posted window messages.
//!
//! `SendMessageA/W` calls the target window procedure immediately and returns
//! its result. A system control answers through the host control model, and a
//! dialog answers through the procedure stored with it. A window of another
//! guest thread is refused because this cooperative runtime cannot block the
//! sender until that thread runs.
//!
//! `GetMessageA/W` retrieves one posted message from the caller's queue. It
//! cannot block: an empty queue answers `-1` with `ERROR_NO_MORE_ITEMS`.
//! `PostQuitMessage` posts `WM_QUIT`, and `GetMessage` answers zero for it.

use super::windows::{
    Desktop, ERROR_INVALID_WINDOW_HANDLE, ERROR_WINDOW_OF_OTHER_THREAD, WindowKind, WindowState,
    dispatch_system_message,
};
use super::{
    ERROR_NOT_ENOUGH_QUOTA, MAX_POSTED_MESSAGES, MODULE, MSG_SIZE, MessageQueues, PostedMessage,
    WM_QUIT, prune_message_queues,
};
use crate::cpu::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::GuestMemory;
use crate::services::{ERROR_NOACCESS, ServicesState};
use std::sync::{Arc, Mutex};

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const WM_NCCREATE: u64 = 0x0081;
const HWND_BROADCAST: u64 = 0xffff;

struct SendTask;

impl CallbackTask for SendTask {
    fn resume(
        &mut self,
        result: u64,
        _: u64,
        _: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        Ok(CallbackStep::Return(result))
    }
}

fn send_message(
    desktop: &Desktop,
    state: &ServicesState,
    args: &Win64Args,
    teb: u64,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let hwnd = args.rcx;
    if hwnd == HWND_BROADCAST {
        state.set_last_error(teb, ERROR_NOT_SUPPORTED);
        return Ok(CallbackStart::Return(0));
    }
    let owner = state.thread_id_of(teb);
    let target = {
        let windows = desktop.windows.lock().expect("guest windows");
        windows.windows.get(&hwnd).map(|window| {
            (
                window.owner,
                window.dialog_proc,
                window.kind,
                window.guest_entry(&windows),
            )
        })
    };
    let Some((window_owner, dialog_proc, kind, entry)) = target else {
        state.set_last_error(teb, ERROR_INVALID_WINDOW_HANDLE);
        return Ok(CallbackStart::Return(0));
    };
    if window_owner != owner {
        state.set_last_error(teb, ERROR_WINDOW_OF_OTHER_THREAD);
        return Ok(CallbackStart::Return(0));
    }
    // A dialog procedure handles WM_INITDIALOG and WM_COMMAND, which belong
    // to no system class. A modeless dialog stores it when it is created.
    let procedure = if dialog_proc != 0 {
        Some(dialog_proc)
    } else if matches!(kind, WindowKind::Guest(_)) {
        entry
    } else {
        None
    };
    if let Some(entry) = procedure {
        return Ok(CallbackStart::Call {
            task: Box::new(SendTask),
            entry,
            args: [hwnd, args.rdx, args.r8, args.r9],
        });
    }
    let message = args.rdx;
    if let Some(result) =
        dispatch_system_message(&desktop.windows, hwnd, message, args.r8, args.r9, memory)
    {
        return Ok(CallbackStart::Return(result));
    }
    Ok(CallbackStart::Return(u64::from(message == WM_NCCREATE)))
}

fn get_message(
    state: &ServicesState,
    queues: &Arc<Mutex<MessageQueues>>,
    args: &Win64Args,
    teb: u64,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let output = args.rcx;
    if output == 0 || !memory.can_write(output, MSG_SIZE) {
        return state.fail(teb, ERROR_NOACCESS, u64::MAX);
    }
    let thread = state.thread_id_of(teb);
    let minimum = args.r8 as u32;
    let maximum = args.r9 as u32;
    let mut queues = queues.lock().expect("guest message queues");
    prune_message_queues(state, &mut queues);
    let queue = queues.entry(thread).or_default();
    let Some(index) = queue
        .iter()
        .position(|message| message.matches(args.rdx, minimum, maximum))
    else {
        // Windows blocks here. This runtime has no host input and cannot
        // block a guest thread, so it reports the empty queue instead.
        return state.fail(teb, ERROR_NO_MORE_ITEMS, u64::MAX);
    };
    let message = queue.remove(index).expect("message index");
    memory
        .write_bytes(output, &message.encode())
        .map_err(ExitReason::MemoryFault)?;
    Ok(if message.message == WM_QUIT { 0 } else { 1 })
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::clone(queues),
    };
    for symbol in ["SendMessageA", "SendMessageW"] {
        let send_state = Arc::clone(state);
        let send_desktop = desktop.clone();
        registry.register_callback_task(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, teb, memory, _| send_message(&send_desktop, &send_state, args, teb, memory),
        );
    }

    for symbol in ["GetMessageA", "GetMessageW"] {
        let get_state = Arc::clone(state);
        let get_queues = Arc::clone(queues);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                get_message(&get_state, &get_queues, args, cpu.gs_base, memory)
            },
        );
    }

    let quit_state = Arc::clone(state);
    let quit_queues = Arc::clone(queues);
    registry.register_with_status(
        MODULE,
        "PostQuitMessage",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            let mut queues = quit_queues.lock().expect("guest message queues");
            prune_message_queues(&quit_state, &mut queues);
            let queue = queues.entry(quit_state.thread_id_of(teb)).or_default();
            if queue.len() >= MAX_POSTED_MESSAGES {
                return quit_state.fail(teb, ERROR_NOT_ENOUGH_QUOTA, 0);
            }
            queue.push_back(PostedMessage {
                hwnd: 0,
                message: WM_QUIT,
                wparam: args.rcx,
                lparam: 0,
                time: quit_state.uptime_millis() as u32,
            });
            Ok(0)
        },
    );
}
