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
    Desktop, ERROR_INVALID_WINDOW_HANDLE, ERROR_WINDOW_OF_OTHER_THREAD, SystemClass, Window,
    WindowKind, WindowState, click_system_button, create_dialog, dispatch_to_window, group_bounds,
    read_ansi_text,
};
use super::{MODULE, MSG_SIZE, MessageQueues, WM_QUIT, prune_message_queues};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus};
use crate::memory::GuestMemory;
use crate::services::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ServicesState};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use xenora_ui_controls::dialog::{BaseUnits, DialogRect, map_dialog_rect, parse_template};

const ERROR_INVALID_DATA: u32 = 13;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const WM_CREATE: u64 = 0x0001;
const WM_NCCREATE: u64 = 0x0081;
const WM_SETFOCUS: u64 = 0x0007;
const WM_KILLFOCUS: u64 = 0x0008;
const WM_NEXTDLGCTL: u64 = 0x0028;
const WM_KEYDOWN: u64 = 0x0100;
const WM_CHAR: u64 = 0x0102;
const WM_SYSCHAR: u64 = 0x0106;
const EM_SETSEL: u64 = 0x00b1;
const WM_GETDLGCODE: u64 = 0x0087;
const WM_COMMAND: u64 = 0x0111;
const WM_INITDIALOG: u64 = 0x0110;
const BM_CLICK: u64 = 0x00f5;
const VK_TAB: u32 = 0x09;
const VK_SHIFT: u32 = 0x10;
const VK_MENU: u32 = 0x12;
const VK_RETURN: u32 = 0x0d;
const VK_ESCAPE: u32 = 0x1b;
const VK_SPACE: u32 = 0x20;
const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const WS_TABSTOP: u32 = 0x0001_0000;
const SS_NOPREFIX: u32 = 0x0000_0080;
const BS_TYPEMASK: u32 = 0x0000_000f;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_RADIOBUTTON: u32 = 0x0000_0004;
const BS_AUTORADIOBUTTON: u32 = 0x0000_0009;
const DLGC_WANTARROWS: u32 = 0x0000_0001;
const DLGC_WANTTAB: u32 = 0x0000_0002;
const DLGC_WANTALLKEYS: u32 = 0x0000_0004;
const DLGC_HASSETSEL: u32 = 0x0000_0008;
const DLGC_WANTCHARS: u32 = 0x0000_0080;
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

/// One synchronous step of the dialog keyboard engine. A step that calls
/// guest code resumes the same task after the guest procedure returns.
enum DialogAction {
    Send {
        target: u64,
        message: u64,
        wparam: u64,
        lparam: u64,
    },
    Focus {
        from: u64,
        to: u64,
    },
    ClickButton {
        control: u64,
    },
    Finish(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogKeyStage {
    Query,
    Mnemonic,
    Run,
}

/// `IsDialogMessage` always answers TRUE for a key it handled, whatever the
/// dialog procedure returned for the resulting `WM_COMMAND`.
struct DialogKeyTask {
    state: Arc<ServicesState>,
    desktop: Desktop,
    desktop_shared: Arc<Mutex<DesktopState>>,
    hwnd: u64,
    thread: u32,
    teb: u64,
    message: u64,
    key: u32,
    message_pointer: u64,
    /// The focused direct child, or zero when the focus is outside the dialog.
    focus: u64,
    /// The `WM_GETDLGCODE` bit this key needs from the focused control.
    required: u32,
    stage: DialogKeyStage,
    actions: VecDeque<DialogAction>,
    /// Mnemonic candidates in tab order, then controls outside the tab walk.
    candidates: Vec<u64>,
    candidate_index: usize,
    candidate_target: u64,
    /// The dispatcher task that finishes a guest call started by the current
    /// action. It is resumed before the keyboard engine continues.
    inner: Option<Box<dyn CallbackTask>>,
}

impl DialogKeyTask {
    fn begin(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        if self.focus == 0 {
            return self.after_query(0, memory);
        }
        // The documented dialog manager asks the control that has the focus
        // which keyboard input it keeps before it navigates.
        let start = dispatch_to_window(
            &self.desktop,
            &self.state,
            self.teb,
            self.focus,
            WM_GETDLGCODE,
            u64::from(self.key),
            self.message_pointer,
            memory,
        )?;
        match start {
            CallbackStart::Return(code) => self.after_query(code, memory),
            CallbackStart::Call { task, entry, args } => {
                self.inner = Some(task);
                Ok(CallbackStep::Call { entry, args })
            }
        }
    }

    fn after_query(
        &mut self,
        code: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if code & (u64::from(DLGC_WANTALLKEYS) | u64::from(self.required)) != 0 {
            return Ok(CallbackStep::Return(0));
        }
        // A control that keeps characters for itself must not have a plain
        // character stolen as a mnemonic. DLGC_HASSETSEL marks the controls
        // that own their selection, such as an edit box.
        if self.message == WM_CHAR && code & u64::from(DLGC_HASSETSEL) != 0 {
            return Ok(CallbackStep::Return(0));
        }
        if matches!(self.message, WM_SYSCHAR | WM_CHAR) {
            if self.key > 0xff {
                return Ok(CallbackStep::Return(0));
            }
            let character = self.key as u8;
            let windows = self.desktop.windows.lock().expect("guest windows");
            self.candidates = mnemonic_candidates(&windows, self.hwnd, character);
            drop(windows);
            self.candidate_index = 0;
            self.stage = DialogKeyStage::Mnemonic;
            return self.query_next_candidate(memory);
        }
        self.plan_and_run(memory)
    }

    /// Ask the next mnemonic candidate for its own `WM_GETDLGCODE`. A guest
    /// class may answer with a callback, so the task resumes here after it.
    fn query_next_candidate(
        &mut self,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        loop {
            let Some(target) = self.candidates.get(self.candidate_index).copied() else {
                return Ok(CallbackStep::Return(0));
            };
            self.candidate_index += 1;
            self.candidate_target = target;
            let start = dispatch_to_window(
                &self.desktop,
                &self.state,
                self.teb,
                target,
                WM_GETDLGCODE,
                u64::from(self.key),
                self.message_pointer,
                memory,
            )?;
            match start {
                CallbackStart::Return(code) => {
                    if code & u64::from(DLGC_HASSETSEL) != 0 {
                        continue;
                    }
                    return self.plan_candidate(memory);
                }
                CallbackStart::Call { task, entry, args } => {
                    self.inner = Some(task);
                    return Ok(CallbackStep::Call { entry, args });
                }
            }
        }
    }

    fn after_candidate(
        &mut self,
        code: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if code & u64::from(DLGC_HASSETSEL) != 0 {
            return self.query_next_candidate(memory);
        }
        self.plan_candidate(memory)
    }

    fn plan_candidate(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        let mut windows = self.desktop.windows.lock().expect("guest windows");
        self.actions = self.mnemonic_plan(&mut windows, self.candidate_target);
        drop(windows);
        self.stage = DialogKeyStage::Run;
        self.run_actions(memory)
    }

    fn plan_and_run(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        let mut windows = self.desktop.windows.lock().expect("guest windows");
        self.actions = self.plan(&mut windows);
        drop(windows);
        self.stage = DialogKeyStage::Run;
        self.run_actions(memory)
    }

    fn plan(&self, windows: &mut WindowState) -> VecDeque<DialogAction> {
        let finish = |result: u64| VecDeque::from([DialogAction::Finish(result)]);
        match self.message {
            WM_KEYDOWN => match self.key {
                VK_TAB => {
                    let previous = self
                        .desktop_shared
                        .lock()
                        .expect("desktop state")
                        .key_state(self.thread, VK_SHIFT)
                        & 0x80
                        != 0;
                    let Some(target) = tab_target(windows, self.hwnd, self.focus, previous) else {
                        return finish(0);
                    };
                    VecDeque::from([
                        DialogAction::Focus {
                            from: self.focus,
                            to: target,
                        },
                        DialogAction::Finish(1),
                    ])
                }
                VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN => {
                    let previous = matches!(self.key, VK_LEFT | VK_UP);
                    let radio = windows.windows.get(&self.focus).is_some_and(is_radiobutton);
                    let target = if radio {
                        radio_target(windows, self.hwnd, self.focus, previous)
                    } else {
                        group_target(windows, self.hwnd, self.focus, previous)
                    };
                    let Some(target) = target else {
                        return finish(0);
                    };
                    // The system moves WS_TABSTOP to the most recently
                    // selected control of the group.
                    move_tab_stop(windows, self.focus, target);
                    let mut plan = VecDeque::new();
                    plan.push_back(DialogAction::Focus {
                        from: self.focus,
                        to: target,
                    });
                    if radio {
                        // Moving between option buttons selects the new one.
                        plan.push_back(DialogAction::ClickButton { control: target });
                    }
                    plan.push_back(DialogAction::Finish(1));
                    plan
                }
                VK_SPACE => {
                    let button = windows.windows.get(&self.focus).is_some_and(|window| {
                        matches!(window.kind, WindowKind::System(SystemClass::Button))
                    });
                    if button {
                        VecDeque::from([
                            DialogAction::ClickButton {
                                control: self.focus,
                            },
                            DialogAction::Finish(1),
                        ])
                    } else {
                        finish(0)
                    }
                }
                VK_RETURN => {
                    let default_id = windows
                        .windows
                        .get(&self.hwnd)
                        .map(|dialog| dialog.default_id)
                        .unwrap_or(0);
                    let id = if default_id == 0 { IDOK } else { default_id };
                    let control = find_child_by_id(windows, self.hwnd, id).unwrap_or(0);
                    VecDeque::from([
                        DialogAction::Send {
                            target: self.hwnd,
                            message: WM_COMMAND,
                            wparam: id,
                            lparam: control,
                        },
                        DialogAction::Finish(1),
                    ])
                }
                VK_ESCAPE => VecDeque::from([
                    DialogAction::Send {
                        target: self.hwnd,
                        message: WM_COMMAND,
                        wparam: IDCANCEL,
                        lparam: 0,
                    },
                    DialogAction::Finish(1),
                ]),
                _ => finish(0),
            },
            _ => finish(0),
        }
    }

    fn mnemonic_plan(&self, windows: &mut WindowState, target: u64) -> VecDeque<DialogAction> {
        let finish = |result: u64| VecDeque::from([DialogAction::Finish(result)]);
        if self.key > 0xff {
            return finish(0);
        }
        let character = self.key as u8;
        let Some(index) = windows
            .windows
            .get(&self.hwnd)
            .and_then(|dialog| dialog.children.iter().position(|child| *child == target))
        else {
            return finish(0);
        };
        let mut plan = VecDeque::new();
        let is_static = windows
            .windows
            .get(&target)
            .is_some_and(|window| matches!(window.kind, WindowKind::System(SystemClass::Static)));
        if is_static {
            // A static label sends the focus to the first tab stop after it.
            let Some(focus) = tab_after(windows, self.hwnd, index) else {
                return finish(0);
            };
            plan.push_back(DialogAction::Focus {
                from: self.focus,
                to: focus,
            });
            plan.push_back(DialogAction::Finish(1));
            return plan;
        }
        let (id, is_button, is_default) = {
            let window = windows.windows.get(&target).expect("mnemonic control");
            let default_id = windows
                .windows
                .get(&self.hwnd)
                .map(|dialog| dialog.default_id)
                .unwrap_or(0);
            (
                u64::from(window.id),
                matches!(window.kind, WindowKind::System(SystemClass::Button)),
                u64::from(window.id) == default_id && default_id != 0,
            )
        };
        plan.push_back(DialogAction::Focus {
            from: self.focus,
            to: target,
        });
        if is_default {
            // The default push button answers with BN_CLICKED directly.
            plan.push_back(DialogAction::Send {
                target: self.hwnd,
                message: WM_COMMAND,
                wparam: id,
                lparam: target,
            });
        } else if is_button && count_mnemonic(windows, self.hwnd, character) <= 1 {
            plan.push_back(DialogAction::ClickButton { control: target });
        }
        plan.push_back(DialogAction::Finish(1));
        plan
    }

    fn run_actions(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        loop {
            let Some(action) = self.actions.pop_front() else {
                return Ok(CallbackStep::Return(0));
            };
            match action {
                DialogAction::Finish(result) => return Ok(CallbackStep::Return(result)),
                DialogAction::Send {
                    target,
                    message,
                    wparam,
                    lparam,
                } => {
                    let alive = self
                        .desktop
                        .windows
                        .lock()
                        .expect("guest windows")
                        .windows
                        .contains_key(&target);
                    if !alive {
                        continue;
                    }
                    match dispatch_to_window(
                        &self.desktop,
                        &self.state,
                        self.teb,
                        target,
                        message,
                        wparam,
                        lparam,
                        memory,
                    )? {
                        CallbackStart::Return(_) => {}
                        CallbackStart::Call { task, entry, args } => {
                            self.inner = Some(task);
                            return Ok(CallbackStep::Call { entry, args });
                        }
                    }
                }
                DialogAction::Focus { from, to } => {
                    if from == to {
                        continue;
                    }
                    self.desktop_shared
                        .lock()
                        .expect("desktop state")
                        .set_focus(self.thread, to);
                    let (kill, set) = {
                        let windows = self.desktop.windows.lock().expect("guest windows");
                        (
                            from != 0 && windows.windows.contains_key(&from),
                            to != 0 && windows.windows.contains_key(&to),
                        )
                    };
                    // Sends run in this order: WM_KILLFOCUS, then WM_SETFOCUS.
                    if set {
                        self.actions.push_front(DialogAction::Send {
                            target: to,
                            message: WM_SETFOCUS,
                            wparam: from,
                            lparam: 0,
                        });
                    }
                    if kill {
                        self.actions.push_front(DialogAction::Send {
                            target: from,
                            message: WM_KILLFOCUS,
                            wparam: to,
                            lparam: 0,
                        });
                    }
                }
                DialogAction::ClickButton { control } => {
                    if let Some(send) = self.click_button(control) {
                        self.actions.push_front(send);
                    }
                }
            }
        }
    }

    fn click_button(&self, control: u64) -> Option<DialogAction> {
        let (kind, parent, enabled, visible) = {
            let windows = self.desktop.windows.lock().expect("guest windows");
            let window = windows.windows.get(&control)?;
            (window.kind, window.parent, window.enabled, window.visible)
        };
        if !enabled || !visible || parent != self.hwnd {
            return None;
        }
        match kind {
            WindowKind::Guest(_) => Some(DialogAction::Send {
                target: control,
                message: BM_CLICK,
                wparam: 0,
                lparam: 0,
            }),
            WindowKind::System(SystemClass::Button) => {
                let mut windows = self.desktop.windows.lock().expect("guest windows");
                let (id, _) = click_system_button(&mut windows, control)?;
                drop(windows);
                Some(DialogAction::Send {
                    target: self.hwnd,
                    message: WM_COMMAND,
                    wparam: id,
                    lparam: control,
                })
            }
            WindowKind::System(_) => None,
        }
    }
}

impl CallbackTask for DialogKeyTask {
    fn resume(
        &mut self,
        mut result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(mut inner) = self.inner.take() {
            match inner.resume(result, teb, memory)? {
                CallbackStep::Call { entry, args } => {
                    self.inner = Some(inner);
                    return Ok(CallbackStep::Call { entry, args });
                }
                CallbackStep::Return(value) => result = value,
            }
            return match self.stage {
                DialogKeyStage::Query => self.after_query(result, memory),
                DialogKeyStage::Mnemonic => self.after_candidate(result, memory),
                DialogKeyStage::Run => self.run_actions(memory),
            };
        }
        match self.stage {
            DialogKeyStage::Query => self.after_query(result, memory),
            DialogKeyStage::Mnemonic => self.after_candidate(result, memory),
            DialogKeyStage::Run => self.run_actions(memory),
        }
    }
}

/// A started `WM_NEXTDLGCTL` fallback: the task that continues after a guest
/// focus callback and its first step.
pub(super) struct NextDialogStart {
    pub task: Box<dyn CallbackTask>,
    pub step: CallbackStep,
}

/// The fallback that `DefDlgProc` runs for an unhandled `WM_NEXTDLGCTL`.
///
/// With a TRUE low word in `lParam`, `wParam` names a direct child to focus.
/// With FALSE, zero moves to the next tab stop and any other value to the
/// previous one, wrapping in both directions. An invalid handle changes
/// nothing. The new control receives the focus notifications and, for an edit
/// box, the documented select-all.
pub(super) fn begin_next_dialog_control(
    desktop: &Desktop,
    hwnd: u64,
    teb: u64,
    wparam: u64,
    lparam: u64,
    memory: &mut GuestMemory,
) -> Result<Option<NextDialogStart>, ExitReason> {
    let thread = desktop.state.thread_id_of(teb);
    let focus = {
        let shared = desktop.shared.lock().expect("desktop state");
        shared.focus_of(thread)
    };
    let (focus, target, select) = {
        let mut windows = desktop.windows.lock().expect("guest windows");
        let Some(dialog) = windows.windows.get(&hwnd) else {
            return Ok(None);
        };
        // Only a dialog procedure has this fallback; a plain guest window
        // keeps its own answer.
        if dialog.dialog_proc == 0 {
            return Ok(None);
        }
        let focus = if is_child(&windows, hwnd, focus) {
            focus
        } else {
            0
        };
        let target = if lparam & 0xffff != 0 {
            if !is_child(&windows, hwnd, wparam) {
                return Ok(None);
            }
            wparam
        } else {
            let Some(target) = tab_target(&windows, hwnd, focus, wparam != 0) else {
                return Ok(None);
            };
            target
        };
        if target == focus {
            return Ok(None);
        }
        let target_id = windows
            .windows
            .get(&target)
            .map(|window| u64::from(window.id))
            .unwrap_or(0);
        let pushbutton = windows.windows.get(&target).is_some_and(|window| {
            matches!(window.kind, WindowKind::System(SystemClass::Button))
                && matches!(window.style & BS_TYPEMASK, 0 | BS_DEFPUSHBUTTON)
        });
        if let Some(dialog) = windows.windows.get_mut(&hwnd) {
            dialog.default_id = if pushbutton {
                target_id
            } else {
                dialog.restore_default_id
            };
        }
        let select = windows
            .windows
            .get(&target)
            .is_some_and(|window| matches!(window.kind, WindowKind::System(SystemClass::Edit)));
        (focus, target, select)
    };
    let mut actions = VecDeque::from([DialogAction::Focus {
        from: focus,
        to: target,
    }]);
    if select {
        actions.push_back(DialogAction::Send {
            target,
            message: EM_SETSEL,
            wparam: 0,
            lparam: u64::MAX,
        });
    }
    actions.push_back(DialogAction::Finish(0));
    let mut task = DialogKeyTask {
        state: Arc::clone(&desktop.state),
        desktop: desktop.clone(),
        desktop_shared: Arc::clone(&desktop.shared),
        hwnd,
        thread,
        teb,
        message: WM_NEXTDLGCTL,
        key: 0,
        message_pointer: 0,
        focus,
        required: 0,
        stage: DialogKeyStage::Run,
        actions,
        candidates: Vec::new(),
        candidate_index: 0,
        candidate_target: 0,
        inner: None,
    };
    let step = task.run_actions(memory)?;
    Ok(Some(NextDialogStart {
        task: Box::new(task),
        step,
    }))
}

fn is_child(windows: &WindowState, dialog: u64, child: u64) -> bool {
    windows
        .windows
        .get(&child)
        .is_some_and(|window| window.parent == dialog)
}

fn is_tab_stop(windows: &WindowState, child: u64) -> bool {
    windows
        .windows
        .get(&child)
        .is_some_and(|window| window.enabled && window.visible && window.style & WS_TABSTOP != 0)
}

fn is_radiobutton(window: &Window) -> bool {
    matches!(window.kind, WindowKind::System(SystemClass::Button))
        && matches!(
            window.style & BS_TYPEMASK,
            BS_RADIOBUTTON | BS_AUTORADIOBUTTON
        )
}

fn is_group_member(windows: &WindowState, child: u64) -> bool {
    windows.windows.get(&child).is_some_and(|window| {
        window.enabled
            && window.visible
            && !matches!(window.kind, WindowKind::System(SystemClass::Static))
    })
}

/// The next (or previous) visible, enabled `WS_TABSTOP` control in creation
/// order. A focus outside the dialog starts at the first or last stop.
fn tab_target(windows: &WindowState, dialog: u64, focus: u64, previous: bool) -> Option<u64> {
    let children = windows.windows.get(&dialog)?.children.clone();
    if children.is_empty() {
        return None;
    }
    let Some(focus_index) = children.iter().position(|child| *child == focus) else {
        return if previous {
            children
                .iter()
                .rev()
                .copied()
                .find(|child| is_tab_stop(windows, *child))
        } else {
            children
                .iter()
                .copied()
                .find(|child| is_tab_stop(windows, *child))
        };
    };
    let count = children.len();
    for offset in 1..=count {
        let step = offset % count;
        let index = if previous {
            (focus_index + count - step) % count
        } else {
            (focus_index + step) % count
        };
        if is_tab_stop(windows, children[index]) {
            return Some(children[index]);
        }
    }
    None
}

/// The first visible, enabled `WS_TABSTOP` control after a static label,
/// wrapping to the start of the dialog.
fn tab_after(windows: &WindowState, dialog: u64, index: usize) -> Option<u64> {
    let children = windows.windows.get(&dialog)?.children.clone();
    if children.is_empty() {
        return None;
    }
    for offset in 1..=children.len() {
        let candidate = children[(index + offset) % children.len()];
        if is_tab_stop(windows, candidate) {
            return Some(candidate);
        }
    }
    None
}

fn group_target(windows: &WindowState, dialog: u64, focus: u64, previous: bool) -> Option<u64> {
    let children = windows.windows.get(&dialog)?.children.clone();
    let focus_index = children.iter().position(|child| *child == focus)?;
    let (start, end) = group_bounds(windows, &children, focus_index);
    let length = end.saturating_sub(start);
    if length <= 1 {
        return is_group_member(windows, focus).then_some(focus);
    }
    let relative = focus_index - start;
    for offset in 1..length {
        let step = offset % length;
        let index = if previous {
            start + (relative + length - step) % length
        } else {
            start + (relative + step) % length
        };
        if is_group_member(windows, children[index]) {
            return Some(children[index]);
        }
    }
    is_group_member(windows, focus).then_some(focus)
}

fn radio_target(windows: &WindowState, dialog: u64, focus: u64, previous: bool) -> Option<u64> {
    let children = windows.windows.get(&dialog)?.children.clone();
    let focus_index = children.iter().position(|child| *child == focus)?;
    let (start, end) = group_bounds(windows, &children, focus_index);
    let length = end.saturating_sub(start);
    if length == 0 {
        return None;
    }
    let relative = focus_index - start;
    for offset in 1..=length {
        let step = offset % length;
        let index = if previous {
            start + (relative + length - step) % length
        } else {
            start + (relative + step) % length
        };
        let candidate = children[index];
        if windows
            .windows
            .get(&candidate)
            .is_some_and(|window| is_radiobutton(window) && window.enabled && window.visible)
        {
            return Some(candidate);
        }
    }
    None
}

/// The documented behaviour of the shared dialog keyboard interface: the
/// system moves `WS_TABSTOP` to the control last reached inside a group, so
/// Tab returns to that control.
fn move_tab_stop(windows: &mut WindowState, from: u64, to: u64) {
    if from == 0 || to == 0 || from == to {
        return;
    }
    let had = windows
        .windows
        .get(&from)
        .is_some_and(|window| window.style & WS_TABSTOP != 0);
    let needs = windows
        .windows
        .get(&to)
        .is_some_and(|window| window.style & WS_TABSTOP == 0);
    if !had || !needs {
        return;
    }
    if let Some(window) = windows.windows.get_mut(&from) {
        window.style &= !WS_TABSTOP;
    }
    if let Some(window) = windows.windows.get_mut(&to) {
        window.style |= WS_TABSTOP;
    }
}

/// The first unescaped `&`-prefixed character of a label, uppercased.
fn mnemonic_of(text: &[u8]) -> Option<u8> {
    let mut index = 0;
    while index < text.len() {
        if text[index] == b'&' {
            if text.get(index + 1) == Some(&b'&') {
                index += 2;
                continue;
            }
            return text.get(index + 1).map(u8::to_ascii_uppercase);
        }
        index += 1;
    }
    None
}

fn mnemonic_matches(window: &Window, character: u8) -> bool {
    if matches!(window.kind, WindowKind::System(SystemClass::Static))
        && window.style & SS_NOPREFIX != 0
    {
        return false;
    }
    mnemonic_of(&window.text) == Some(character.to_ascii_uppercase())
}

/// Mnemonic candidates in tab order. The tab-stop walk starts at the first
/// enabled, visible stop and wraps; controls outside that walk follow in
/// creation order so a static label can still own a mnemonic.
fn mnemonic_candidates(windows: &WindowState, dialog: u64, character: u8) -> Vec<u64> {
    let Some(dialog_window) = windows.windows.get(&dialog) else {
        return Vec::new();
    };
    let children = &dialog_window.children;
    let mut ordered = Vec::with_capacity(children.len());
    if let Some(first) = children
        .iter()
        .position(|child| is_tab_stop(windows, *child))
    {
        for offset in 0..children.len() {
            let child = children[(first + offset) % children.len()];
            if is_tab_stop(windows, child) {
                ordered.push(child);
            }
        }
    }
    for child in children {
        if !is_tab_stop(windows, *child) {
            ordered.push(*child);
        }
    }
    ordered.retain(|child| {
        windows.windows.get(child).is_some_and(|window| {
            window.enabled && window.visible && mnemonic_matches(window, character)
        })
    });
    ordered
}

fn count_mnemonic(windows: &WindowState, dialog: u64, character: u8) -> usize {
    let Some(dialog_window) = windows.windows.get(&dialog) else {
        return 0;
    };
    dialog_window
        .children
        .iter()
        .filter(|child| {
            windows.windows.get(child).is_some_and(|window| {
                window.enabled && window.visible && mnemonic_matches(window, character)
            })
        })
        .count()
}

fn find_child_by_id(windows: &WindowState, dialog: u64, id: u64) -> Option<u64> {
    let dialog_window = windows.windows.get(&dialog)?;
    dialog_window.children.iter().copied().find(|child| {
        windows
            .windows
            .get(child)
            .is_some_and(|window| u64::from(window.id) == id)
    })
}

fn required_dlg_code(message: u64, key: u32) -> u32 {
    if message == WM_SYSCHAR {
        return DLGC_WANTALLKEYS;
    }
    if message == WM_CHAR {
        return DLGC_WANTCHARS;
    }
    match key {
        VK_TAB => DLGC_WANTTAB,
        VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN => DLGC_WANTARROWS,
        VK_SPACE => DLGC_WANTCHARS,
        _ => DLGC_WANTALLKEYS,
    }
}

fn is_dialog_message(
    desktop: &Desktop,
    state: &Arc<ServicesState>,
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
    if message != WM_KEYDOWN && message != WM_CHAR && message != WM_SYSCHAR {
        return Ok(CallbackStart::Return(0));
    }
    // A plain character is a mnemonic only while Alt is held down. Windows
    // sends such input as WM_SYSCHAR after translation; a guest may also post
    // WM_CHAR directly, and the dialog manager applies the same rule.
    let alt = desktop_shared
        .lock()
        .expect("desktop state")
        .key_state(thread, VK_MENU)
        & 0x80
        != 0;
    if message == WM_CHAR && (!alt || key == 0) {
        return Ok(CallbackStart::Return(0));
    }
    let handled = message == WM_SYSCHAR
        || message == WM_CHAR
        || matches!(
            key,
            VK_TAB | VK_RETURN | VK_ESCAPE | VK_SPACE | VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN
        );
    if !handled {
        return Ok(CallbackStart::Return(0));
    }
    let focus = {
        let shared = desktop_shared.lock().expect("desktop state");
        shared.focus_of(thread)
    };
    let focus = {
        let windows = desktop.windows.lock().expect("guest windows");
        if is_child(&windows, hwnd, focus) {
            focus
        } else {
            0
        }
    };
    let required = required_dlg_code(message, key);
    let mut task = DialogKeyTask {
        state: Arc::clone(state),
        desktop: desktop.clone(),
        desktop_shared: Arc::clone(desktop_shared),
        hwnd,
        thread,
        teb,
        message,
        key,
        message_pointer: args.rdx,
        focus,
        required,
        stage: DialogKeyStage::Query,
        actions: VecDeque::new(),
        candidates: Vec::new(),
        candidate_index: 0,
        candidate_target: 0,
        inner: None,
    };
    let step = task.begin(memory)?;
    Ok(match step {
        CallbackStep::Call { entry, args } => CallbackStart::Call {
            task: Box::new(task),
            entry,
            args,
        },
        CallbackStep::Return(result) => CallbackStart::Return(result),
    })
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
        state: Arc::clone(state),
        shared: Arc::clone(desktop_shared),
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
