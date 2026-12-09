// SPDX-License-Identifier: GPL-3.0-or-later

//! Dialog templates, the modeless dialog engine and `MessageBox`.
//!
//! `CreateDialogIndirectParamA` and `CreateDialogIndirectParamW` read a
//! `DLGTEMPLATE` or `DLGTEMPLATEEX` from guest memory, create the dialog and
//! its controls, and send `WM_INITDIALOG`.
//!
//! `DialogBoxIndirectParamA` and `DialogBoxIndirectParamW` use the same
//! creation path and then run a cooperative modal loop. The loop takes posted
//! messages for the dialog from the owner thread's queue and calls the dialog
//! procedure until it calls `EndDialog`. It has no host input: a dialog that
//! posts no message and does not end during `WM_INITDIALOG` returns `-1` with
//! `ERROR_NO_MORE_ITEMS`.
//!
//! `MessageBoxA/W` cannot wait for a user. Xenora's documented headless
//! policy answers with the box's **default button**: the first button, or the
//! one `MB_DEFBUTTON2` to `MB_DEFBUTTON4` selects. The caption and text are
//! read and validated, then shown to no one.

use super::desktop::DesktopState;
use super::dialog_creation::{PreparedChild, prepare};
use super::windows::{
    Desktop, ERROR_INVALID_WINDOW_HANDLE, ERROR_WINDOW_OF_OTHER_THREAD, WindowState, create_dialog,
    dispatch_to_window, read_ansi_text,
};
use super::{MODULE, MSG_SIZE, MessageQueues, WM_QUIT, prune_message_queues};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus};
use crate::memory::GuestMemory;
use crate::services::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ServicesState};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use xenora_ui_controls::dialog::{BaseUnits, DialogRect, map_dialog_rect, parse_template};

const ERROR_INVALID_DATA: u32 = 13;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const WM_CREATE: u64 = 0x0001;
const WM_NCCREATE: u64 = 0x0081;
const WM_KEYDOWN: u64 = 0x0100;
const WM_COMMAND: u64 = 0x0111;
const WM_INITDIALOG: u64 = 0x0110;
const VK_TAB: u32 = 0x09;
const VK_RETURN: u32 = 0x0d;
const VK_ESCAPE: u32 = 0x1b;
const WS_TABSTOP: u32 = 0x0001_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const MAX_TEMPLATE_BYTES: usize = 65_536;
const RECT_BYTES: u64 = 16;

const MB_OK: u32 = 0x0000;
const MB_OKCANCEL: u32 = 0x0001;
const MB_ABORTRETRYIGNORE: u32 = 0x0002;
const MB_YESNOCANCEL: u32 = 0x0003;
const MB_YESNO: u32 = 0x0004;
const MB_RETRYCANCEL: u32 = 0x0005;
const MB_CANCELTRYCONTINUE: u32 = 0x0006;
const MB_DEFBUTTON2: u32 = 0x0100;
const MB_DEFBUTTON3: u32 = 0x0200;
const MB_DEFBUTTON4: u32 = 0x0300;

const IDOK: u64 = 1;
const IDCANCEL: u64 = 2;
const IDABORT: u64 = 3;
const IDRETRY: u64 = 4;
const IDIGNORE: u64 = 5;
const IDYES: u64 = 6;
const IDNO: u64 = 7;
const IDTRYAGAIN: u64 = 10;
const IDCONTINUE: u64 = 11;

struct DialogRecord {
    base: BaseUnits,
    modal: bool,
}

#[derive(Default)]
pub(super) struct DialogState {
    dialogs: BTreeMap<u64, DialogRecord>,
    /// Results written by `EndDialog` for a modal dialog, until its task reads
    /// them. A modeless dialog never inserts one.
    results: BTreeMap<u64, u64>,
}

fn set_dialog_proc(windows: &Arc<Mutex<WindowState>>, hwnd: u64, procedure: u64) {
    if let Some(window) = windows
        .lock()
        .expect("guest windows")
        .windows
        .get_mut(&hwnd)
    {
        window.dialog_proc = procedure;
    }
}

fn read_template(memory: &GuestMemory, address: u64) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut bytes = Vec::new();
    for offset in 0..MAX_TEMPLATE_BYTES as u64 {
        match memory.read_u8(address.checked_add(offset).ok_or(ERROR_NOACCESS)?) {
            Ok(byte) => bytes.push(byte),
            Err(_) => break,
        }
    }
    if bytes.is_empty() {
        return Err(ERROR_NOACCESS);
    }
    Ok(bytes)
}

/// The documented button order of each message-box type.
fn message_box_buttons(kind: u32) -> Option<&'static [u64]> {
    match kind {
        MB_OK => Some(&[IDOK]),
        MB_OKCANCEL => Some(&[IDOK, IDCANCEL]),
        MB_ABORTRETRYIGNORE => Some(&[IDABORT, IDRETRY, IDIGNORE]),
        MB_YESNOCANCEL => Some(&[IDYES, IDNO, IDCANCEL]),
        MB_YESNO => Some(&[IDYES, IDNO]),
        MB_RETRYCANCEL => Some(&[IDRETRY, IDCANCEL]),
        MB_CANCELTRYCONTINUE => Some(&[IDCANCEL, IDTRYAGAIN, IDCONTINUE]),
        _ => None,
    }
}

/// Bits a `MessageBox` call may set. Everything else is refused.
fn message_box_flags(flags: u32) -> bool {
    // Type, icon, default button, modality and the documented window hints.
    // MB_SERVICE_NOTIFICATION would need a desktop that serves another
    // session, which does not exist here.
    const KNOWN: u32 = 0x0000_000f // type: OK, OKCANCEL, ABORTRETRYIGNORE, ...
        | 0x0000_00f0 // MB_USERICON and the other icon values
        | 0x0000_0f00 // MB_DEFBUTTON1 to MB_DEFBUTTON4
        | 0x0000_3000 // MB_APPLMODAL, MB_SYSTEMMODAL, MB_TASKMODAL
        | 0x0000_4000 // MB_HELP
        | 0x001f_0000; // MB_SETFOREGROUND, MB_DEFAULT_DESKTOP_ONLY,
    // MB_TOPMOST, MB_RIGHT, MB_RTLREADING
    flags & !KNOWN == 0
}

fn choose_default_button(flags: u32) -> Option<u64> {
    let kind = flags & 0x0000_000f;
    let buttons = message_box_buttons(kind)?;
    let selected = match flags & 0x0000_0300 {
        MB_DEFBUTTON2 => 1,
        MB_DEFBUTTON3 => 2,
        MB_DEFBUTTON4 => 3,
        _ => 0,
    };
    Some(buttons[selected.min(buttons.len() - 1)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BootstrapStage {
    Nonclient,
    Client,
    Init,
    Modal,
}

/// Sends `WM_NCCREATE` and `WM_CREATE` to every guest-class dialog child,
/// then `WM_INITDIALOG`. A refused child removes the whole dialog subtree and
/// releases every guest allocation.
struct DialogBootstrapTask {
    state: Arc<ServicesState>,
    desktop: Desktop,
    dialogs: Arc<Mutex<DialogState>>,
    hwnd: u64,
    procedure: u64,
    owner: u32,
    init_parameter: u64,
    first_control: u64,
    modal: bool,
    children: Vec<PreparedChild>,
    index: usize,
    stage: BootstrapStage,
    committed: bool,
    modal_task: Option<ModalTask>,
}

impl DialogBootstrapTask {
    fn fail(&mut self, memory: &mut GuestMemory, teb: u64, error: u32) -> CallbackStep {
        for child in &mut self.children {
            child.release(memory);
        }
        {
            let mut shared = self.dialogs.lock().expect("dialog state");
            shared.dialogs.remove(&self.hwnd);
            shared.results.remove(&self.hwnd);
        }
        self.desktop.remove_window(self.hwnd, None);
        self.committed = true;
        self.state.set_last_error(teb, error);
        CallbackStep::Return(if self.modal { u64::MAX } else { 0 })
    }

    fn init_step(&mut self) -> CallbackStep {
        self.stage = BootstrapStage::Init;
        CallbackStep::Call {
            entry: self.procedure,
            args: [
                self.hwnd,
                WM_INITDIALOG,
                self.first_control,
                self.init_parameter,
            ],
        }
    }

    fn next_child_step(&mut self) -> CallbackStep {
        self.stage = BootstrapStage::Nonclient;
        let child = &self.children[self.index];
        CallbackStep::Call {
            entry: child.entry,
            args: [child.hwnd, WM_NCCREATE, 0, child.scratch],
        }
    }
}

impl Drop for DialogBootstrapTask {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        {
            let mut shared = self.dialogs.lock().expect("dialog state");
            shared.dialogs.remove(&self.hwnd);
            shared.results.remove(&self.hwnd);
        }
        self.desktop.remove_window(self.hwnd, None);
        let allocations: Vec<u64> = self
            .children
            .iter_mut()
            .flat_map(PreparedChild::take_allocations)
            .collect();
        if !allocations.is_empty() {
            self.desktop.retire_allocations(allocations);
        }
    }
}

impl CallbackTask for DialogBootstrapTask {
    fn resume(
        &mut self,
        result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        match self.stage {
            BootstrapStage::Nonclient => {
                if result == 0 {
                    return Ok(self.fail(memory, teb, ERROR_INVALID_DATA));
                }
                self.stage = BootstrapStage::Client;
                let child = &self.children[self.index];
                Ok(CallbackStep::Call {
                    entry: child.entry,
                    args: [child.hwnd, WM_CREATE, 0, child.scratch],
                })
            }
            BootstrapStage::Client => {
                if result == u64::MAX {
                    return Ok(self.fail(memory, teb, ERROR_INVALID_DATA));
                }
                self.children[self.index].release(memory);
                self.index += 1;
                if self.index < self.children.len() {
                    return Ok(self.next_child_step());
                }
                Ok(self.init_step())
            }
            BootstrapStage::Init => {
                if self.modal {
                    let mut modal = ModalTask {
                        state: Arc::clone(&self.state),
                        desktop: self.desktop.clone(),
                        dialogs: Arc::clone(&self.dialogs),
                        hwnd: self.hwnd,
                        procedure: self.procedure,
                        owner: self.owner,
                        finished: false,
                    };
                    self.committed = true;
                    self.stage = BootstrapStage::Modal;
                    let step = modal.resume(result, teb, memory)?;
                    self.modal_task = Some(modal);
                    return Ok(step);
                }
                self.committed = true;
                Ok(CallbackStep::Return(self.hwnd))
            }
            BootstrapStage::Modal => {
                let Some(modal) = &mut self.modal_task else {
                    return Ok(CallbackStep::Return(u64::MAX));
                };
                modal.resume(result, teb, memory)
            }
        }
    }
}

fn start_bootstrap(mut task: DialogBootstrapTask) -> CallbackStart {
    let first = task
        .children
        .first()
        .map(|child| (child.entry, child.hwnd, child.scratch));
    if let Some((entry, hwnd, scratch)) = first {
        CallbackStart::Call {
            task: Box::new(task),
            entry,
            args: [hwnd, WM_NCCREATE, 0, scratch],
        }
    } else {
        task.stage = BootstrapStage::Init;
        let procedure = task.procedure;
        let hwnd = task.hwnd;
        let first_control = task.first_control;
        let init_parameter = task.init_parameter;
        CallbackStart::Call {
            task: Box::new(task),
            entry: procedure,
            args: [hwnd, WM_INITDIALOG, first_control, init_parameter],
        }
    }
}

fn modal_refuse(state: &ServicesState, teb: u64, error: u32) -> CallbackStart {
    state.set_last_error(teb, error);
    CallbackStart::Return(u64::MAX)
}

struct ModalTask {
    state: Arc<ServicesState>,
    desktop: Desktop,
    dialogs: Arc<Mutex<DialogState>>,
    hwnd: u64,
    procedure: u64,
    owner: u32,
    finished: bool,
}

impl ModalTask {
    fn take_result(&self) -> Option<u64> {
        self.dialogs
            .lock()
            .expect("dialog state")
            .results
            .remove(&self.hwnd)
    }

    fn alive(&self) -> bool {
        self.desktop
            .windows
            .lock()
            .expect("guest windows")
            .windows
            .contains_key(&self.hwnd)
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        {
            let mut shared = self.dialogs.lock().expect("dialog state");
            shared.dialogs.remove(&self.hwnd);
            shared.results.remove(&self.hwnd);
        }
        self.desktop.remove_window(self.hwnd, None);
    }
}

impl Drop for ModalTask {
    fn drop(&mut self) {
        self.finish();
    }
}

impl CallbackTask for ModalTask {
    fn resume(
        &mut self,
        _: u64,
        teb: u64,
        _: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(result) = self.take_result() {
            self.finish();
            return Ok(CallbackStep::Return(result));
        }
        let next = {
            let mut queues = self.desktop.queues.lock().expect("guest message queues");
            prune_message_queues(&self.state, &mut queues);
            let queue = queues.entry(self.owner).or_default();
            let index = queue.iter().position(|message| {
                message.hwnd == self.hwnd || (message.hwnd == 0 && message.message == WM_QUIT)
            });
            index.and_then(|index| queue.remove(index))
        };
        let Some(message) = next else {
            // No host input can arrive, so a dialog that posts nothing cannot
            // make progress. It ends with the transport's documented failure.
            self.finish();
            self.state.set_last_error(teb, ERROR_NO_MORE_ITEMS);
            return Ok(CallbackStep::Return(u64::MAX));
        };
        if message.message == WM_QUIT {
            self.finish();
            return Ok(CallbackStep::Return(u64::MAX));
        }
        if !self.alive() {
            self.finish();
            self.state.set_last_error(teb, ERROR_INVALID_WINDOW_HANDLE);
            return Ok(CallbackStep::Return(u64::MAX));
        }
        Ok(CallbackStep::Call {
            entry: self.procedure,
            args: [
                self.hwnd,
                u64::from(message.message),
                message.wparam,
                message.lparam,
            ],
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn start_modal(
    desktop: &Desktop,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    shared: &Arc<Mutex<DialogState>>,
    args: &crate::imports::Win64Args,
    teb: u64,
    wide: bool,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let owner = state.thread_id_of(teb);
    let procedure = args.r9;
    let init_parameter = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
    if procedure == 0 || memory.fetch_instruction_byte(procedure).is_err() {
        return Ok(modal_refuse(state, teb, ERROR_INVALID_PARAMETER));
    }
    let parent = args.r8;
    if parent != 0
        && !windows
            .lock()
            .expect("guest windows")
            .windows
            .contains_key(&parent)
    {
        return Ok(modal_refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE));
    }
    let bytes = match read_template(memory, args.rdx) {
        Ok(bytes) => bytes,
        Err(error) => return Ok(modal_refuse(state, teb, error)),
    };
    let template = match parse_template(&bytes) {
        Ok(template) => template,
        Err(_) => return Ok(modal_refuse(state, teb, ERROR_INVALID_DATA)),
    };
    let base = match template.font.as_ref() {
        Some(font) => BaseUnits::from_font(font.point_size, 96).unwrap_or(BaseUnits::SHELL_8PT),
        None => BaseUnits::SYSTEM,
    };
    let creation = match create_dialog(windows, owner, parent, &template, base) {
        Ok(creation) => creation,
        Err(error) => return Ok(modal_refuse(state, teb, error)),
    };
    let hwnd = creation.hwnd;
    let children = match prepare(memory, &creation.children, hwnd, args.rcx, wide) {
        Ok(children) => children,
        Err(error) => {
            desktop.remove_window(hwnd, None);
            return Ok(modal_refuse(state, teb, error));
        }
    };
    set_dialog_proc(windows, hwnd, procedure);
    shared
        .lock()
        .expect("dialog state")
        .dialogs
        .insert(hwnd, DialogRecord { base, modal: true });
    let first_control = windows
        .lock()
        .expect("guest windows")
        .windows
        .get(&hwnd)
        .and_then(|window| window.children.first().copied())
        .unwrap_or(0);
    let task = DialogBootstrapTask {
        state: Arc::clone(state),
        desktop: desktop.clone(),
        dialogs: Arc::clone(shared),
        hwnd,
        procedure,
        owner,
        init_parameter,
        first_control,
        modal: true,
        children,
        index: 0,
        stage: BootstrapStage::Nonclient,
        committed: false,
        modal_task: None,
    };
    Ok(start_bootstrap(task))
}

/// A command dispatched by `IsDialogMessage` always answers TRUE, whatever
/// the dialog procedure returned for `WM_COMMAND`.
struct DialogCommandTask {
    inner: Box<dyn CallbackTask>,
}

impl CallbackTask for DialogCommandTask {
    fn resume(
        &mut self,
        result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        match self.inner.resume(result, teb, memory)? {
            CallbackStep::Call { entry, args } => Ok(CallbackStep::Call { entry, args }),
            CallbackStep::Return(_) => Ok(CallbackStep::Return(1)),
        }
    }
}

fn dialog_command(
    desktop: &Desktop,
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    id: u64,
    control: u64,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let start = dispatch_to_window(desktop, state, teb, hwnd, WM_COMMAND, id, control, memory)?;
    Ok(match start {
        CallbackStart::Return(_) => CallbackStart::Return(1),
        CallbackStart::Call { task, entry, args } => CallbackStart::Call {
            task: Box::new(DialogCommandTask { inner: task }),
            entry,
            args,
        },
    })
}

fn tab_stops(windows: &WindowState, dialog: u64) -> Vec<u64> {
    let Some(parent) = windows.windows.get(&dialog) else {
        return Vec::new();
    };
    parent
        .children
        .iter()
        .copied()
        .filter(|child| {
            windows.windows.get(child).is_some_and(|window| {
                window.enabled && window.visible && window.style & WS_TABSTOP != 0
            })
        })
        .collect()
}

fn default_push_button(windows: &WindowState, dialog: u64) -> Option<(u64, u64)> {
    let parent = windows.windows.get(&dialog)?;
    parent.children.iter().copied().find_map(|child| {
        windows.windows.get(&child).and_then(|window| {
            (window.enabled && window.visible && window.style & BS_DEFPUSHBUTTON != 0)
                .then_some((u64::from(window.id), child))
        })
    })
}

fn is_dialog_message(
    desktop: &Desktop,
    state: &ServicesState,
    desktop_shared: &Arc<Mutex<DesktopState>>,
    args: &crate::imports::Win64Args,
    teb: u64,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let hwnd = args.rcx;
    if hwnd == 0 {
        return state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, CallbackStart::Return(0));
    }
    if args.rdx == 0 {
        return state.fail(teb, ERROR_NOACCESS, CallbackStart::Return(0));
    }
    let thread = state.thread_id_of(teb);
    {
        let windows = desktop.windows.lock().expect("guest windows");
        let Some(window) = windows.windows.get(&hwnd) else {
            return state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, CallbackStart::Return(0));
        };
        if window.owner != thread {
            return state.fail(teb, ERROR_WINDOW_OF_OTHER_THREAD, CallbackStart::Return(0));
        }
    }
    let mut bytes = [0u8; MSG_SIZE];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return state.fail(teb, ERROR_NOACCESS, CallbackStart::Return(0));
    }
    let read_u64 =
        |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let read_u32 =
        |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let message_window = read_u64(0);
    let message = u64::from(read_u32(8));
    let key = read_u64(16) as u32;
    // A thread message has no window and is not a dialog message.
    if message_window == 0 {
        return Ok(CallbackStart::Return(0));
    }
    if message_window != hwnd {
        let parent = desktop
            .windows
            .lock()
            .expect("guest windows")
            .windows
            .get(&message_window)
            .map(|window| window.parent);
        if parent != Some(hwnd) {
            return Ok(CallbackStart::Return(0));
        }
    }
    if message != WM_KEYDOWN {
        return Ok(CallbackStart::Return(0));
    }
    match key {
        VK_TAB => {
            let stops = {
                let windows = desktop.windows.lock().expect("guest windows");
                tab_stops(&windows, hwnd)
            };
            if stops.is_empty() {
                return Ok(CallbackStart::Return(0));
            }
            let mut shared = desktop_shared.lock().expect("desktop state");
            let focus = shared.focus_of(thread);
            let index = stops
                .iter()
                .position(|child| *child == focus)
                .map_or(0, |index| (index + 1) % stops.len());
            shared.set_focus(thread, stops[index]);
            Ok(CallbackStart::Return(1))
        }
        VK_RETURN => {
            let (id, control) = {
                let windows = desktop.windows.lock().expect("guest windows");
                default_push_button(&windows, hwnd).unwrap_or((IDOK, 0))
            };
            dialog_command(desktop, state, teb, hwnd, id, control, memory)
        }
        VK_ESCAPE => dialog_command(desktop, state, teb, hwnd, IDCANCEL, 0, memory),
        _ => Ok(CallbackStart::Return(0)),
    }
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
    desktop_shared: &Arc<Mutex<DesktopState>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::clone(queues),
    };
    let shared = Arc::new(Mutex::new(DialogState::default()));

    registry.register_with_status(
        MODULE,
        "GetDialogBaseUnits",
        ServiceStatus::Partial,
        |_, _, _| {
            let base = BaseUnits::SYSTEM;
            Ok(u64::from(
                (base.x as u32 & 0xffff) | ((base.y as u32 & 0xffff) << 16),
            ))
        },
    );

    let map_state = Arc::clone(state);
    let map_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "MapDialogRect",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let base = map_shared
                .lock()
                .expect("dialog state")
                .dialogs
                .get(&args.rcx)
                .map(|record| record.base);
            let Some(base) = base else {
                // Only a dialog has dialog base units.
                return map_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            if args.rdx == 0 || !memory.can_write(args.rdx, RECT_BYTES as usize) {
                return map_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let mut bytes = [0; RECT_BYTES as usize];
            if memory.read_bytes(args.rdx, &mut bytes).is_err() {
                return map_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let read =
                |offset: usize| i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            let rect = DialogRect {
                x: read(0),
                y: read(4),
                width: read(8),
                height: read(12),
            };
            let Some(pixels) = map_dialog_rect(rect, base) else {
                return map_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            for (offset, value) in [pixels.x, pixels.y, pixels.width, pixels.height]
                .into_iter()
                .enumerate()
            {
                bytes[offset * 4..offset * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            let _ = memory.write_bytes(args.rdx, &bytes);
            Ok(1)
        },
    );

    let message_desktop = desktop.clone();
    let message_state = Arc::clone(state);
    let message_shared = Arc::clone(desktop_shared);
    for symbol in ["IsDialogMessageA", "IsDialogMessageW"] {
        let desktop = message_desktop.clone();
        let state = Arc::clone(&message_state);
        let shared = Arc::clone(&message_shared);
        registry.register_callback_task(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, teb, memory, _| {
                is_dialog_message(&desktop, &state, &shared, args, teb, memory)
            },
        );
    }

    // The template is always Unicode, so the A and W entry points share one
    // implementation; only the symbol a guest imports differs.
    for (symbol, wide) in [
        ("CreateDialogIndirectParamA", false),
        ("CreateDialogIndirectParamW", true),
    ] {
        let create_state = Arc::clone(state);
        let create_windows = Arc::clone(windows);
        let create_shared = Arc::clone(&shared);
        let create_desktop = desktop.clone();
        registry.register_callback_task(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, teb, memory, _| {
                let owner = create_state.thread_id_of(teb);
                // RCX hInstance, RDX template, R8 parent, R9 dialog procedure,
                // stack 4 the init parameter.
                let template_address = args.rdx;
                let parent = args.r8;
                let procedure = args.r9;
                let init_parameter = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
                if procedure == 0 || memory.fetch_instruction_byte(procedure).is_err() {
                    return Ok(super::windows::refuse(
                        &create_state,
                        teb,
                        ERROR_INVALID_PARAMETER,
                    ));
                }
                if parent != 0
                    && !create_windows
                        .lock()
                        .expect("guest windows")
                        .windows
                        .contains_key(&parent)
                {
                    return Ok(super::windows::refuse(
                        &create_state,
                        teb,
                        ERROR_INVALID_WINDOW_HANDLE,
                    ));
                }
                let bytes = match read_template(memory, template_address) {
                    Ok(bytes) => bytes,
                    Err(error) => return Ok(super::windows::refuse(&create_state, teb, error)),
                };
                let template = match parse_template(&bytes) {
                    Ok(template) => template,
                    Err(_) => {
                        return Ok(super::windows::refuse(
                            &create_state,
                            teb,
                            ERROR_INVALID_DATA,
                        ));
                    }
                };
                let base = match template.font.as_ref() {
                    Some(font) => {
                        BaseUnits::from_font(font.point_size, 96).unwrap_or(BaseUnits::SHELL_8PT)
                    }
                    None => BaseUnits::SYSTEM,
                };
                let creation = match create_dialog(&create_windows, owner, parent, &template, base)
                {
                    Ok(creation) => creation,
                    Err(error) => return Ok(super::windows::refuse(&create_state, teb, error)),
                };
                let hwnd = creation.hwnd;
                let children = match prepare(memory, &creation.children, hwnd, args.rcx, wide) {
                    Ok(children) => children,
                    Err(error) => {
                        create_desktop.remove_window(hwnd, None);
                        return Ok(super::windows::refuse(&create_state, teb, error));
                    }
                };
                let first_control = create_windows
                    .lock()
                    .expect("guest windows")
                    .windows
                    .get(&hwnd)
                    .and_then(|window| window.children.first().copied())
                    .unwrap_or(0);
                set_dialog_proc(&create_windows, hwnd, procedure);
                create_shared
                    .lock()
                    .expect("dialog state")
                    .dialogs
                    .insert(hwnd, DialogRecord { base, modal: false });
                let task = DialogBootstrapTask {
                    state: Arc::clone(&create_state),
                    desktop: create_desktop.clone(),
                    dialogs: Arc::clone(&create_shared),
                    hwnd,
                    procedure,
                    owner,
                    init_parameter,
                    first_control,
                    modal: false,
                    children,
                    index: 0,
                    stage: BootstrapStage::Nonclient,
                    committed: false,
                    modal_task: None,
                };
                Ok(start_bootstrap(task))
            },
        );
    }

    let end_state = Arc::clone(state);
    let end_shared = Arc::clone(&shared);
    let end_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "EndDialog",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            let owner = end_desktop
                .windows
                .lock()
                .expect("guest windows")
                .owner_of(args.rcx);
            if owner != Some(end_state.thread_id_of(teb)) {
                return end_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            let mut shared = end_shared.lock().expect("dialog state");
            let Some(record) = shared.dialogs.remove(&args.rcx) else {
                return end_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            if record.modal {
                shared.results.insert(args.rcx, args.rdx);
            }
            drop(shared);
            end_desktop.remove_window(args.rcx, None);
            Ok(1)
        },
    );

    for (symbol, wide) in [
        ("DialogBoxIndirectParamA", false),
        ("DialogBoxIndirectParamW", true),
    ] {
        let modal_state = Arc::clone(state);
        let modal_windows = Arc::clone(windows);
        let modal_shared = Arc::clone(&shared);
        let modal_desktop = desktop.clone();
        registry.register_callback_task(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, teb, memory, _| {
                start_modal(
                    &modal_desktop,
                    &modal_state,
                    &modal_windows,
                    &modal_shared,
                    args,
                    teb,
                    wide,
                    memory,
                )
            },
        );
    }

    for (symbol, unicode) in [("MessageBoxA", false), ("MessageBoxW", true)] {
        let box_state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                // MessageBox(hwnd, text, caption, type).
                let flags = args.r9 as u32;
                if !message_box_flags(flags) {
                    return box_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                let text_address = args.rdx;
                let caption_address = args.r8;
                if unicode {
                    for address in [text_address, caption_address] {
                        if address == 0 {
                            continue;
                        }
                        // The string must end inside the window this call reads;
                        // an unterminated caption is refused like a bad pointer.
                        let mut terminated = false;
                        for offset in 0..4096u64 {
                            match memory.read_u16(address + offset * 2) {
                                Ok(0) => {
                                    terminated = true;
                                    break;
                                }
                                Ok(_) => {}
                                Err(_) => return box_state.fail(teb, ERROR_NOACCESS, 0),
                            }
                        }
                        if !terminated {
                            return box_state.fail(teb, ERROR_NOACCESS, 0);
                        }
                    }
                } else {
                    for address in [text_address, caption_address] {
                        if address != 0 && read_ansi_text(memory, address, 65_536).is_err() {
                            return box_state.fail(teb, ERROR_NOACCESS, 0);
                        }
                    }
                }
                match choose_default_button(flags) {
                    Some(button) => Ok(button),
                    None => box_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    fn setup() -> (ImportRegistry, GuestMemory) {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let windows = Arc::new(Mutex::new(super::super::windows::WindowState::default()));
        let queues = Arc::new(Mutex::new(super::super::MessageQueues::new()));
        let mut registry = ImportRegistry::new();
        super::super::register_with_windows(&mut registry, &state, windows, queues);
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x3000, MemoryPermissions::READ_WRITE)
            .unwrap();
        (registry, memory)
    }

    fn call(
        registry: &ImportRegistry,
        memory: &mut GuestMemory,
        symbol: &str,
        args: [u64; 4],
    ) -> u64 {
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.into()))
            .unwrap();
        let mut cpu = CpuState::default();
        cpu.set(Register::Rcx, args[0]);
        cpu.set(Register::Rdx, args[1]);
        cpu.set(Register::R8, args[2]);
        cpu.set(Register::R9, args[3]);
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    }

    #[test]
    fn message_box_returns_the_default_button_and_checks_wide_text() {
        let (registry, mut memory) = setup();
        memory.write_bytes(0x1000, b"Save?\0").unwrap();
        memory.write_bytes(0x1020, b"Xenora\0").unwrap();
        let flags = u64::from(MB_YESNO | MB_DEFBUTTON2);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "MessageBoxA",
                [0, 0x1000, 0x1020, flags]
            ),
            7,
            "MB_YESNO|MB_DEFBUTTON2 answers IDNO"
        );
        let wide: Vec<u8> = "Xenora"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0, 0])
            .collect();
        memory.write_bytes(0x1100, &wide).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "MessageBoxW",
                [0, 0x1100, 0x1100, u64::from(MB_OK)]
            ),
            1
        );
        // A wide text whose 4096-unit window holds no terminator is refused.
        let unterminated = vec![0x41, 0x00].repeat(4096);
        memory.write_bytes(0x1200, &unterminated).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "MessageBoxW",
                [0, 0x1200, 0, u64::from(MB_OK)]
            ),
            0
        );
    }

    #[test]
    fn the_default_button_follows_the_documented_order() {
        assert_eq!(choose_default_button(MB_OK), Some(IDOK));
        assert_eq!(choose_default_button(MB_OKCANCEL), Some(IDOK));
        assert_eq!(
            choose_default_button(MB_OKCANCEL | MB_DEFBUTTON2),
            Some(IDCANCEL)
        );
        assert_eq!(choose_default_button(MB_ABORTRETRYIGNORE), Some(IDABORT));
        assert_eq!(
            choose_default_button(MB_ABORTRETRYIGNORE | MB_DEFBUTTON3),
            Some(IDIGNORE)
        );
        assert_eq!(choose_default_button(MB_YESNO), Some(IDYES));
        assert_eq!(choose_default_button(MB_YESNO | MB_DEFBUTTON2), Some(IDNO));
        assert_eq!(choose_default_button(MB_RETRYCANCEL), Some(IDRETRY));
        assert_eq!(choose_default_button(MB_CANCELTRYCONTINUE), Some(IDCANCEL));
        // Only four buttons exist, so MB_DEFBUTTON4 on a two-button box
        // selects the last one.
        assert_eq!(choose_default_button(MB_YESNO | MB_DEFBUTTON4), Some(IDNO));
        assert_eq!(choose_default_button(0x0009), None);
    }

    #[test]
    fn unknown_message_box_bits_are_refused() {
        assert!(message_box_flags(MB_OK | 0x10 | 0x100));
        assert!(message_box_flags(MB_YESNO | 0x0000_4000 | 0x0004_0000));
        assert!(!message_box_flags(0x0080_0000));
    }

    #[test]
    fn both_modeless_dialog_entry_points_are_registered() {
        let (registry, _) = setup();
        for symbol in ["CreateDialogIndirectParamA", "CreateDialogIndirectParamW"] {
            assert!(
                registry
                    .resolve(MODULE, &ImportName::Name(symbol.into()))
                    .is_some(),
                "{symbol} is registered"
            );
        }
    }
}
