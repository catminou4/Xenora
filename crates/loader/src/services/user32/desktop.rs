// SPDX-License-Identifier: GPL-3.0-or-later

//! Focus, capture, pointer, caret, keyboard state and the process clipboard.
//!
//! These services describe one process-local desktop. There is no host input
//! and no pointer device: key state is always up, the pointer only moves when
//! the guest moves it, and no service waits for input. The clipboard follows
//! the documented ownership and text-format rules; its `HGLOBAL` values are
//! process-heap block addresses, so a successful `SetClipboardData` copies the
//! block and frees it, exactly as Windows transfers ownership.

use super::windows::{
    Desktop, ERROR_INVALID_WINDOW_HANDLE, ERROR_WINDOW_OF_OTHER_THREAD, WindowState,
    read_ansi_text, write_ansi_text,
};
use super::{MODULE, MessageQueues};
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
    ServicesState,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use xenora_ui_controls::clipboard::{
    CF_TEXT, CF_UNICODETEXT, Clipboard, ClipboardError, MAX_CLIPBOARD_BYTES, ansi_from_wide,
};

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_DATA: u32 = 13;
const MAX_CARET_DIMENSION: u32 = 64;
const MAX_REGISTERED_FORMAT_NAME: usize = 255;
const POINT_SIZE: usize = 8;
const IDC_ARROW: u16 = 32512;
const IDC_LAST_STANDARD: u16 = 32650;

struct CaretState {
    position: (i32, i32),
    visible: bool,
}

struct CursorState {
    position: (i32, i32),
    visible: i32,
    handle: u64,
}

impl Default for CursorState {
    fn default() -> Self {
        Self {
            position: (0, 0),
            visible: 1,
            handle: 0,
        }
    }
}

#[derive(Default)]
pub(super) struct DesktopState {
    focus: BTreeMap<u32, u64>,
    active: BTreeMap<u32, u64>,
    capture: BTreeMap<u32, u64>,
    caret: BTreeMap<u32, CaretState>,
    cursor: CursorState,
    pub(super) clipboard: Clipboard,
    /// The 256-byte key state of each thread's input queue. No host key ever
    /// enters it; `SetKeyboardState` and posted input are the only writers.
    key_state: BTreeMap<u32, [u8; 256]>,
}

impl DesktopState {
    pub(super) fn focus_of(&self, thread: u32) -> u64 {
        self.focus.get(&thread).copied().unwrap_or(0)
    }

    pub(super) fn set_focus(&mut self, thread: u32, hwnd: u64) -> u64 {
        self.focus.insert(thread, hwnd).unwrap_or(0)
    }

    /// The key state of one virtual key for a thread. Zero means up or absent.
    pub(super) fn key_state(&self, thread: u32, key: u32) -> u8 {
        self.key_state
            .get(&thread)
            .map(|state| state[(key & 0xff) as usize])
            .unwrap_or(0)
    }

    pub(super) fn keyboard_state(&self, thread: u32) -> [u8; 256] {
        self.key_state.get(&thread).copied().unwrap_or([0; 256])
    }

    pub(super) fn set_key_state(&mut self, thread: u32, state: [u8; 256]) {
        self.key_state.insert(thread, state);
    }
}

fn map_clipboard_error(state: &ServicesState, teb: u64, error: ClipboardError) -> u32 {
    let mapped = match error {
        ClipboardError::AlreadyOpen { .. } | ClipboardError::NotOwner { .. } => ERROR_ACCESS_DENIED,
        ClipboardError::NotOpen => 1418, // ERROR_CLIPBOARD_NOT_OPEN
        ClipboardError::TooLarge { .. } | ClipboardError::FormatTableFull => {
            ERROR_NOT_ENOUGH_MEMORY
        }
        ClipboardError::InvalidFormat { .. } | ClipboardError::InvalidName => {
            ERROR_INVALID_PARAMETER
        }
    };
    state.set_last_error(teb, mapped);
    mapped
}

/// Read the bytes of one process-heap block, which is how Xenora models an
/// `HGLOBAL` value.
fn read_heap_block(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u8>, u32> {
    let size = memory
        .heap_allocation_size(PROCESS_HEAP, address)
        .ok_or(ERROR_INVALID_HANDLE)?;
    if size > limit {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut bytes = vec![0; size];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    Ok(bytes)
}

const ERROR_INVALID_HANDLE: u32 = 6;

fn clipboard_text_payload(bytes: &[u8], unicode: bool) -> Result<String, u32> {
    if unicode {
        if !bytes.len().is_multiple_of(2) {
            return Err(ERROR_INVALID_DATA);
        }
        let mut units = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.as_chunks::<2>().0 {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
    } else {
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        let mut text = String::new();
        for &byte in &bytes[..end] {
            text.push(
                char::from_u32(u32::from(xenora_ui_controls::clipboard::wide_from_ansi(
                    byte,
                )))
                .unwrap_or('\u{fffd}'),
            );
        }
        Ok(text)
    }
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
    shared: &Arc<Mutex<DesktopState>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::clone(queues),
        state: Arc::clone(state),
        shared: Arc::clone(shared),
    };

    register_focus(registry, state, &desktop, shared);
    register_pointer(registry, state, shared);
    register_clipboard(registry, state, shared);
}

fn register_focus(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    desktop: &Desktop,
    shared: &Arc<Mutex<DesktopState>>,
) {
    let focus_state = Arc::clone(state);
    let focus_desktop = desktop.clone();
    let focus_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "SetFocus",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let thread = focus_state.thread_id_of(teb);
            focus_desktop.reap_exited_windows(&focus_state, memory);
            let target = args.rcx;
            if target != 0 {
                let owner = focus_desktop
                    .windows
                    .lock()
                    .expect("guest windows")
                    .owner_of(target);
                match owner {
                    Some(owner) if owner == thread => {}
                    Some(_) => {
                        return focus_state.fail(teb, ERROR_WINDOW_OF_OTHER_THREAD, 0);
                    }
                    None => {
                        return focus_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                    }
                }
            }
            let previous = {
                let mut shared = focus_shared.lock().expect("desktop state");
                shared.focus.insert(thread, target).unwrap_or(0)
            };
            // A system edit records the documented focus change and queues
            // its EN_SETFOCUS or EN_KILLFOCUS for the parent.
            focus_desktop.sync_edit_focus(memory, thread, previous, target);
            Ok(previous)
        },
    );

    let get_focus_state = Arc::clone(state);
    let get_focus_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetFocus",
        ServiceStatus::Partial,
        move |_, cpu, _| {
            let thread = get_focus_state.thread_id_of(cpu.gs_base);
            let shared = get_focus_shared.lock().expect("desktop state");
            Ok(shared.focus.get(&thread).copied().unwrap_or(0))
        },
    );

    let active_state = Arc::clone(state);
    let active_desktop = desktop.clone();
    let active_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "SetActiveWindow",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let thread = active_state.thread_id_of(teb);
            active_desktop.reap_exited_windows(&active_state, memory);
            let target = args.rcx;
            if target != 0 {
                let owner = active_desktop
                    .windows
                    .lock()
                    .expect("guest windows")
                    .owner_of(target);
                match owner {
                    Some(owner) if owner == thread => {}
                    Some(_) => {
                        return active_state.fail(teb, ERROR_WINDOW_OF_OTHER_THREAD, 0);
                    }
                    None => {
                        return active_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                    }
                }
            }
            let (previous, previous_focus) = {
                let mut shared = active_shared.lock().expect("desktop state");
                let previous = shared.active.insert(thread, target).unwrap_or(0);
                let previous_focus = if target != 0 {
                    shared.focus.insert(thread, target).unwrap_or(0)
                } else {
                    0
                };
                (previous, previous_focus)
            };
            if target != 0 {
                active_desktop.sync_edit_focus(memory, thread, previous_focus, target);
            }
            Ok(previous)
        },
    );

    let get_active_state = Arc::clone(state);
    let get_active_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetActiveWindow",
        ServiceStatus::Partial,
        move |_, cpu, _| {
            let thread = get_active_state.thread_id_of(cpu.gs_base);
            let shared = get_active_shared.lock().expect("desktop state");
            Ok(shared
                .active
                .get(&thread)
                .or_else(|| shared.focus.get(&thread))
                .copied()
                .unwrap_or(0))
        },
    );

    let foreground_state = Arc::clone(state);
    let foreground_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetForegroundWindow",
        ServiceStatus::Partial,
        move |_, cpu, _| {
            let thread = foreground_state.thread_id_of(cpu.gs_base);
            let shared = foreground_shared.lock().expect("desktop state");
            Ok(shared
                .active
                .get(&thread)
                .or_else(|| shared.focus.get(&thread))
                .copied()
                .unwrap_or(0))
        },
    );

    for symbol in ["SetCapture", "GetCapture", "ReleaseCapture"] {
        let capture_state = Arc::clone(state);
        let capture_desktop = desktop.clone();
        let capture_shared = Arc::clone(shared);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let thread = capture_state.thread_id_of(teb);
                capture_desktop.reap_exited_windows(&capture_state, memory);
                let mut shared = capture_shared.lock().expect("desktop state");
                match symbol {
                    "GetCapture" => Ok(shared.capture.get(&thread).copied().unwrap_or(0)),
                    "ReleaseCapture" => {
                        shared.capture.remove(&thread);
                        Ok(1)
                    }
                    _ => {
                        let target = args.rcx;
                        if target != 0 {
                            let owner = capture_desktop
                                .windows
                                .lock()
                                .expect("guest windows")
                                .owner_of(target);
                            match owner {
                                Some(owner) if owner == thread => {}
                                Some(_) => {
                                    return capture_state.fail(
                                        teb,
                                        ERROR_WINDOW_OF_OTHER_THREAD,
                                        0,
                                    );
                                }
                                None => {
                                    return capture_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                                }
                            }
                        }
                        let previous = shared.capture.insert(thread, target).unwrap_or(0);
                        Ok(previous)
                    }
                }
            },
        );
    }
}

fn register_pointer(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    shared: &Arc<Mutex<DesktopState>>,
) {
    let pointer_state = Arc::clone(state);
    let cursor_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetCursorPos",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rcx == 0 || !memory.can_write(args.rcx, POINT_SIZE) {
                return pointer_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let position = cursor_shared.lock().expect("desktop state").cursor.position;
            let mut bytes = [0; POINT_SIZE];
            bytes[..4].copy_from_slice(&position.0.to_le_bytes());
            bytes[4..].copy_from_slice(&position.1.to_le_bytes());
            let _ = memory.write_bytes(args.rcx, &bytes);
            Ok(1)
        },
    );

    let set_cursor_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "SetCursorPos",
        ServiceStatus::Partial,
        move |args, _, _| {
            let mut shared = set_cursor_shared.lock().expect("desktop state");
            shared.cursor.position = (args.rcx as i32, args.rdx as i32);
            Ok(1)
        },
    );

    let show_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "ShowCursor",
        ServiceStatus::Partial,
        move |args, _, _| {
            let mut shared = show_shared.lock().expect("desktop state");
            let delta = if args.rcx as i32 != 0 { 1 } else { -1 };
            shared.cursor.visible = shared.cursor.visible.saturating_add(delta);
            Ok(shared.cursor.visible as i64 as u64)
        },
    );

    for symbol in ["SetCursor", "GetCursor"] {
        let cursor_shared = Arc::clone(shared);
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, move |args, _, _| {
            let mut shared = cursor_shared.lock().expect("desktop state");
            let previous = shared.cursor.handle;
            if symbol == "SetCursor" {
                shared.cursor.handle = args.rcx;
            }
            Ok(previous)
        });
    }

    let load_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "LoadCursorA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let name = args.rdx;
            if (1..=u64::from(u16::MAX)).contains(&name) {
                let ordinal = name as u16;
                if (IDC_ARROW..=IDC_LAST_STANDARD).contains(&ordinal) {
                    // A cursor is a synthetic token; there is no host cursor.
                    return Ok(u64::from(ordinal));
                }
            }
            match read_ansi_text(memory, name, 64) {
                Ok(text) if text.eq_ignore_ascii_case(b"IDC_ARROW") => Ok(u64::from(IDC_ARROW)),
                Ok(_) => load_state.fail(teb, ERROR_NOT_SUPPORTED, 0),
                Err(error) => load_state.fail(teb, error, 0),
            }
        },
    );

    for symbol in ["GetKeyState", "GetAsyncKeyState"] {
        let key_state = Arc::clone(state);
        let key_shared = Arc::clone(shared);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, _| {
                let thread = key_state.thread_id_of(cpu.gs_base);
                if args.rcx > 0xff {
                    return Ok(0);
                }
                let state = key_shared
                    .lock()
                    .expect("desktop state")
                    .key_state(thread, args.rcx as u32);
                // The high bit is the down state. The low toggle bit is not
                // modelled, and no host key arrives asynchronously.
                Ok(if state & 0x80 != 0 { 0x8000 } else { 0 })
            },
        );
    }

    for symbol in ["GetKeyboardState", "SetKeyboardState"] {
        let keyboard_state = Arc::clone(state);
        let keyboard_shared = Arc::clone(shared);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                if args.rcx == 0 {
                    return keyboard_state.fail(teb, ERROR_NOACCESS, 0);
                }
                let thread = keyboard_state.thread_id_of(teb);
                if symbol == "GetKeyboardState" {
                    if !memory.can_write(args.rcx, 256) {
                        return keyboard_state.fail(teb, ERROR_NOACCESS, 0);
                    }
                    let state = keyboard_shared
                        .lock()
                        .expect("desktop state")
                        .keyboard_state(thread);
                    let _ = memory.write_bytes(args.rcx, &state);
                    return Ok(1);
                }
                let mut state = [0; 256];
                if memory.read_bytes(args.rcx, &mut state).is_err() {
                    return keyboard_state.fail(teb, ERROR_NOACCESS, 0);
                }
                keyboard_shared
                    .lock()
                    .expect("desktop state")
                    .set_key_state(thread, state);
                Ok(1)
            },
        );
    }

    // Caret services. A caret belongs to the thread that created it.
    let create_state = Arc::clone(state);
    let create_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "CreateCaret",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let thread = create_state.thread_id_of(teb);
            let width = args.r8 as u32;
            let height = args.r9 as u32;
            if args.rdx != 0 {
                return create_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
            }
            if width > MAX_CARET_DIMENSION || height > MAX_CARET_DIMENSION {
                return create_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let owner = create_shared
                .lock()
                .expect("desktop state")
                .focus
                .get(&thread)
                .copied();
            let _ = memory;
            let window = if args.rcx != 0 {
                args.rcx
            } else {
                owner.unwrap_or(0)
            };
            if window == 0 {
                return create_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            let mut shared = create_shared.lock().expect("desktop state");
            shared.caret.insert(
                thread,
                CaretState {
                    position: (0, 0),
                    visible: false,
                },
            );
            Ok(1)
        },
    );

    for (symbol, visible) in [("ShowCaret", true), ("HideCaret", false)] {
        let caret_state = Arc::clone(state);
        let caret_shared = Arc::clone(shared);
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, move |_, cpu, _| {
            let thread = caret_state.thread_id_of(cpu.gs_base);
            let mut shared = caret_shared.lock().expect("desktop state");
            match shared.caret.get_mut(&thread) {
                Some(caret) => {
                    caret.visible = visible;
                    Ok(1)
                }
                None => caret_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0),
            }
        });
    }

    let destroy_state = Arc::clone(state);
    let destroy_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "DestroyCaret",
        ServiceStatus::Partial,
        move |_, cpu, _| {
            let thread = destroy_state.thread_id_of(cpu.gs_base);
            let removed = destroy_shared
                .lock()
                .expect("desktop state")
                .caret
                .remove(&thread)
                .is_some();
            Ok(u64::from(removed))
        },
    );

    let position_state = Arc::clone(state);
    let position_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "SetCaretPos",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let thread = position_state.thread_id_of(cpu.gs_base);
            let mut shared = position_shared.lock().expect("desktop state");
            match shared.caret.get_mut(&thread) {
                Some(caret) => {
                    caret.position = (args.rcx as i32, args.rdx as i32);
                    Ok(1)
                }
                None => position_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0),
            }
        },
    );

    let get_position_state = Arc::clone(state);
    let get_position_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetCaretPos",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rcx == 0 || !memory.can_write(args.rcx, POINT_SIZE) {
                return get_position_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let thread = get_position_state.thread_id_of(teb);
            let position = {
                let shared = get_position_shared.lock().expect("desktop state");
                match shared.caret.get(&thread) {
                    Some(caret) => caret.position,
                    None => {
                        return get_position_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                    }
                }
            };
            let mut bytes = [0; POINT_SIZE];
            bytes[..4].copy_from_slice(&position.0.to_le_bytes());
            bytes[4..].copy_from_slice(&position.1.to_le_bytes());
            let _ = memory.write_bytes(args.rcx, &bytes);
            Ok(1)
        },
    );
}

fn register_clipboard(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    shared: &Arc<Mutex<DesktopState>>,
) {
    for symbol in ["OpenClipboard", "CloseClipboard", "EmptyClipboard"] {
        let clipboard_state = Arc::clone(state);
        let clipboard_shared = Arc::clone(shared);
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, move |_, cpu, _| {
            let teb = cpu.gs_base;
            let thread = clipboard_state.thread_id_of(teb);
            let mut shared = clipboard_shared.lock().expect("desktop state");
            let result = match symbol {
                "OpenClipboard" => shared.clipboard.open(thread),
                "CloseClipboard" => shared.clipboard.close(thread),
                _ => shared.clipboard.empty(thread),
            };
            match result {
                Ok(()) => Ok(1),
                Err(error) => {
                    clipboard_state.fail(teb, map_clipboard_error(&clipboard_state, teb, error), 0)
                }
            }
        });
    }

    let set_state = Arc::clone(state);
    let set_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "SetClipboardData",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let format = args.rcx as u32;
            let handle = args.rdx;
            if handle == 0 {
                // Delayed rendering needs an owner window that answers
                // WM_RENDERFORMAT; Xenora has no such delivery.
                return set_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let bytes = match read_heap_block(memory, handle, MAX_CLIPBOARD_BYTES) {
                Ok(bytes) => bytes,
                Err(error) => return set_state.fail(teb, error, 0),
            };
            let thread = set_state.thread_id_of(teb);
            let mut shared = set_shared.lock().expect("desktop state");
            let result = match format {
                CF_UNICODETEXT => match clipboard_text_payload(&bytes, true) {
                    Ok(text) => shared.clipboard.set_wide_text(thread, &text),
                    Err(error) => {
                        return set_state.fail(teb, error, 0);
                    }
                },
                CF_TEXT => {
                    let end = bytes
                        .iter()
                        .position(|byte| *byte == 0)
                        .unwrap_or(bytes.len());
                    shared.clipboard.set_ansi_text(thread, &bytes[..end])
                }
                _ => shared.clipboard.set_bytes(thread, format, bytes),
            };
            if let Err(error) = result {
                let mapped = map_clipboard_error(&set_state, teb, error);
                return set_state.fail(teb, mapped, 0);
            }
            drop(shared);
            // The call succeeds, so the system owns the block: release it.
            memory.release_heap_allocation(PROCESS_HEAP, handle);
            Ok(handle)
        },
    );

    let get_state = Arc::clone(state);
    let get_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetClipboardData",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let format = args.rcx as u32;
            let payload = {
                let shared = get_shared.lock().expect("desktop state");
                if shared.clipboard.owner().is_none() {
                    return get_state.fail(teb, 1418, 0); // ERROR_CLIPBOARD_NOT_OPEN
                }
                shared.clipboard.payload(format)
            };
            let Some(payload) = payload else {
                return get_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            let address = match memory.map_heap_allocation(PROCESS_HEAP, payload.len().max(1)) {
                Ok(address) => address,
                Err(_) => return get_state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0),
            };
            if let Err(error) = memory.write_bytes(address, &payload) {
                memory.release_heap_allocation(PROCESS_HEAP, address);
                return Err(ExitReason::MemoryFault(error));
            }
            Ok(address)
        },
    );

    let available_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "IsClipboardFormatAvailable",
        ServiceStatus::Partial,
        move |args, _, _| {
            let shared = available_shared.lock().expect("desktop state");
            Ok(u64::from(
                shared.clipboard.is_format_available(args.rcx as u32),
            ))
        },
    );

    let enum_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "EnumClipboardFormats",
        ServiceStatus::Partial,
        move |args, _, _| {
            let shared = enum_shared.lock().expect("desktop state");
            let formats = shared.clipboard.formats();
            Ok(formats
                .into_iter()
                .find(|format| *format > args.rcx as u32)
                .map_or(0, u64::from))
        },
    );

    let register_state = Arc::clone(state);
    let register_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "RegisterClipboardFormatA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let name = match read_ansi_text(memory, args.rcx, MAX_REGISTERED_FORMAT_NAME) {
                Ok(name) => name,
                Err(error) => return register_state.fail(teb, error, 0),
            };
            let name = match std::str::from_utf8(&name) {
                Ok(name) => name,
                Err(_) => return register_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
            };
            let mut shared = register_shared.lock().expect("desktop state");
            match shared.clipboard.register_format(name) {
                Ok(format) => Ok(u64::from(format)),
                Err(error) => {
                    let mapped = map_clipboard_error(&register_state, teb, error);
                    register_state.fail(teb, mapped, 0)
                }
            }
        },
    );

    let name_state = Arc::clone(state);
    let name_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetClipboardFormatNameA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let name = {
                let shared = name_shared.lock().expect("desktop state");
                shared
                    .clipboard
                    .format_name(args.rcx as u32)
                    .map(str::to_owned)
            };
            let Some(name) = name else {
                return name_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            let bytes: Vec<u8> = name
                .chars()
                .map(ansi_from_wide)
                .take(MAX_REGISTERED_FORMAT_NAME)
                .collect();
            match write_ansi_text(memory, args.rdx, args.r8 as u32, &bytes) {
                Ok(copied) => Ok(u64::from(copied)),
                Err(error) => name_state.fail(teb, error, 0),
            }
        },
    );

    let sequence_shared = Arc::clone(shared);
    registry.register_with_status(
        MODULE,
        "GetClipboardSequenceNumber",
        ServiceStatus::Partial,
        move |_, _, _| {
            let shared = sequence_shared.lock().expect("desktop state");
            Ok(u64::from(shared.clipboard.sequence_number()))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuState;
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::MemoryPermissions;
    use crate::services::MockClock;

    fn setup() -> (ImportRegistry, Arc<ServicesState>, Arc<Mutex<WindowState>>) {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let windows = Arc::new(Mutex::new(WindowState::default()));
        let queues = Arc::new(Mutex::new(MessageQueues::new()));
        let mut registry = ImportRegistry::new();
        super::super::register_with_windows(&mut registry, &state, Arc::clone(&windows), queues);
        (registry, state, windows)
    }

    fn call(
        registry: &ImportRegistry,
        memory: &mut GuestMemory,
        module: &str,
        symbol: &str,
        args: [u64; 4],
    ) -> u64 {
        let descriptor = registry
            .resolve(module, &ImportName::Name(symbol.into()))
            .unwrap();
        let mut cpu = CpuState::default();
        cpu.set(crate::cpu::Register::Rcx, args[0]);
        cpu.set(crate::cpu::Register::Rdx, args[1]);
        cpu.set(crate::cpu::Register::R8, args[2]);
        cpu.set(crate::cpu::Register::R9, args[3]);
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    }

    #[test]
    fn pointer_and_key_state_are_stable_and_honest() {
        let (registry, state, _) = setup();
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x2000, MemoryPermissions::READ_WRITE)
            .unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "SetCursorPos",
                [40, 30, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "GetCursorPos",
                [0x1000, 0, 0, 0]
            ),
            1
        );
        assert_eq!(memory.read_u32(0x1000).unwrap(), 40);
        assert_eq!(memory.read_u32(0x1004).unwrap(), 30);
        assert_eq!(
            call(&registry, &mut memory, MODULE, "ShowCursor", [0, 0, 0, 0]),
            0
        );
        assert_eq!(
            call(&registry, &mut memory, MODULE, "ShowCursor", [1, 0, 0, 0]),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "GetKeyState",
                [0x10, 0, 0, 0]
            ),
            0
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "GetKeyboardState",
                [0x1000, 0, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "LoadCursorA",
                [0, 32512, 0, 0]
            ),
            32512
        );
        let _ = state;
    }

    #[test]
    fn the_clipboard_copies_blocks_and_converts_text() {
        let (registry, state, _) = setup();
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x4000, MemoryPermissions::READ_WRITE)
            .unwrap();
        // Map a heap block the way GlobalAlloc does, then hand it over.
        let text: Vec<u8> = "Hi \u{20ac}"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0, 0])
            .collect();
        let handle = memory
            .map_heap_allocation(crate::memory::PROCESS_HEAP, text.len())
            .unwrap();
        assert_ne!(handle, 0);
        memory.write_bytes(handle, &text).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "SetClipboardData",
                [13, handle, 0, 0]
            ),
            0,
            "the clipboard is not open yet"
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "OpenClipboard",
                [0, 0, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "SetClipboardData",
                [13, handle, 0, 0]
            ),
            handle
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "IsClipboardFormatAvailable",
                [1, 0, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "IsClipboardFormatAvailable",
                [13, 0, 0, 0]
            ),
            1
        );
        let ansi = call(
            &registry,
            &mut memory,
            MODULE,
            "GetClipboardData",
            [1, 0, 0, 0],
        );
        assert_ne!(ansi, 0);
        assert_eq!(memory.read_u8(ansi).unwrap(), b'H');
        assert_eq!(memory.read_u8(ansi + 3).unwrap(), 0x80);
        assert_eq!(memory.read_u8(ansi + 4).unwrap(), 0);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "EnumClipboardFormats",
                [0, 0, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "EnumClipboardFormats",
                [1, 0, 0, 0]
            ),
            13
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "EnumClipboardFormats",
                [13, 0, 0, 0]
            ),
            0
        );
        let format = call(
            &registry,
            &mut memory,
            MODULE,
            "RegisterClipboardFormatA",
            [0x1100, 0, 0, 0],
        );
        let _ = format;
        memory.write_bytes(0x1100, b"Xenora.Private\0").unwrap();
        let format = call(
            &registry,
            &mut memory,
            MODULE,
            "RegisterClipboardFormatA",
            [0x1100, 0, 0, 0],
        );
        assert_eq!(format, 0xC000);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "CloseClipboard",
                [0, 0, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "GetClipboardData",
                [13, 0, 0, 0]
            ),
            0
        );
        let _ = state;
    }

    #[test]
    fn focus_and_capture_reject_a_foreign_window() {
        let (registry, state, windows) = setup();
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        {
            let mut windows = windows.lock().unwrap();
            let mut window = super::super::windows::Window::new(
                super::super::windows::WindowKind::System(
                    super::super::windows::SystemClass::Button,
                ),
                state.thread_id,
                0,
                0,
            );
            window.owner = state.thread_id + 1;
            windows.windows.insert(0x5555, window);
        }
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "SetFocus",
                [0x5555, 0, 0, 0]
            ),
            0
        );
        assert_eq!(
            call(&registry, &mut memory, MODULE, "GetFocus", [0, 0, 0, 0]),
            0
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "SetCapture",
                [0x5555, 0, 0, 0]
            ),
            0
        );
        // A caret belongs to the calling thread, so its window may be any
        // window; only focus and capture belong to one thread.
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "CreateCaret",
                [0x5555, 0, 2, 16]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                MODULE,
                "ShowCaret",
                [0x5555, 0, 0, 0]
            ),
            1
        );
        let _ = state;
    }
}
