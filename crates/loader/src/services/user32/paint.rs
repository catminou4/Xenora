// SPDX-License-Identifier: GPL-3.0-or-later

//! Headless painting for the desktop model.
//!
//! A window owns one RGBA client surface. [`render`] fills it with the window
//! background, then paints each visible child with the chrome documented in
//! `xenora_ui_controls::paint`: a static's text, a button's face and border,
//! an edit's text and selection, a list box's rows and selection, a combo
//! box's field, arrow and selected text, and a scrollbar's thumb from its live
//! range.
//!
//! `BeginPaint` and `EndPaint` drive this path, and so does `GetDC`/`ReleaseDC`
//! and a `WM_PAINT` sent to a system control. The surface is kept in the window
//! table, so a test can read the exact pixels instead of losing them.
//!
//! There is no device context, no clipping region, no font other than the
//! 3x5 bitmap font, no theme and no menu bar. Only the six control classes
//! named above paint. A window of any class fills its background; a child of
//! another class paints nothing, so an unmodelled child stays empty on the
//! parent's background.

use super::windows::{ERROR_INVALID_WINDOW_HANDLE, SystemClass, WindowKind, WindowState};
use super::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, MODULE, MessageQueues};
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::memory::GuestMemory;
use crate::services::{ERROR_NOT_ENOUGH_MEMORY, ServicesState};
use std::sync::{Arc, Mutex};
use xenora_ui_controls::clipboard::wide_from_ansi;
use xenora_ui_controls::edit::EditBuffer;
use xenora_ui_controls::paint::{
    BUTTON_FACE, Rect, Surface, WINDOW, draw_button, draw_combo_box, draw_edit, draw_edit_control,
    draw_list_box, draw_scrollbar, draw_static,
};

const FIRST_DC: u64 = 0x4443_0000_0000;
/// Outstanding device contexts are bounded like the window table.
const MAX_DCS: usize = 64;
const PAINTSTRUCT_SIZE: usize = 72;
const RECT_SIZE: usize = 16;
const SCROLLINFO_SIZE: usize = 28;
const SIF_RANGE: u32 = 0x0001;
const SIF_PAGE: u32 = 0x0002;
const SIF_POS: u32 = 0x0004;
const SIF_TRACKPOS: u32 = 0x0010;
const SIF_DISABLENOSCROLL: u32 = 0x0008;
const SIF_ALL: u32 = SIF_RANGE | SIF_PAGE | SIF_POS | SIF_DISABLENOSCROLL | SIF_TRACKPOS;
const SB_BOTH: u32 = 3;
const SB_CTL: u32 = 2;

/// Paint one window and its visible children into its client surface.
///
/// Returns `false` for an unknown window or a client rectangle that cannot
/// hold a surface. On success the surface is stored on the window and the
/// dirty flag clears.
pub(super) fn render(windows: &mut WindowState, hwnd: u64) -> bool {
    let Some(window) = windows.windows.get(&hwnd) else {
        return false;
    };
    let width = window.rect.width.max(0) as u32;
    let height = window.rect.height.max(0) as u32;
    let Some(mut surface) = Surface::new(width, height) else {
        return false;
    };
    surface.fill_rect(
        Rect::new(0, 0, width as i32, height as i32),
        if matches!(window.kind, WindowKind::System(SystemClass::Dialog)) {
            BUTTON_FACE
        } else {
            WINDOW
        },
    );
    let children = window.children.clone();
    for child in children {
        let Some(child) = windows.windows.get(&child) else {
            continue;
        };
        if !child.visible {
            continue;
        }
        let rect = Rect::new(
            child.rect.x,
            child.rect.y,
            child.rect.width,
            child.rect.height,
        );
        if rect.width <= 0 || rect.height <= 0 {
            continue;
        }
        match child.kind {
            WindowKind::System(SystemClass::Static) => {
                draw_static(&mut surface, rect, &child.text, child.enabled);
            }
            WindowKind::System(SystemClass::Button) => {
                draw_button(
                    &mut surface,
                    rect,
                    &child.text,
                    child.check != 0,
                    child.enabled,
                );
            }
            WindowKind::System(SystemClass::Edit) => {
                if child.edit.is_some() {
                    if let Some(edit) = child.edit_for_render() {
                        draw_edit_control(&mut surface, rect, &edit, child.enabled);
                    }
                } else {
                    // A window that was inserted without the edit creation path
                    // carries only the legacy text and selection fields. It
                    // keeps the pre-model painter so the original synthetic
                    // scenes stay byte-identical; a real control always has a
                    // model and follows the documented focus rules.
                    let text = ansi_text(&child.text);
                    let mut buffer = EditBuffer::new(text.encode_utf16().count().max(1));
                    buffer.set_text(&text);
                    buffer.set_selection(child.selection.0 as usize, child.selection.1 as usize);
                    draw_edit(
                        &mut surface,
                        rect,
                        &child.text,
                        buffer.selection(),
                        child.enabled,
                    );
                }
            }
            WindowKind::System(SystemClass::ListBox) => {
                draw_list_box(&mut surface, rect, &child.list, child.enabled, child.style);
            }
            WindowKind::System(SystemClass::ComboBox) => {
                let index = child.list.cursor();
                let text = if index >= 0 {
                    child
                        .list
                        .item(index as usize)
                        .unwrap_or(child.text.as_slice())
                } else {
                    child.text.as_slice()
                };
                draw_combo_box(&mut surface, rect, text, child.enabled);
            }
            WindowKind::System(SystemClass::ScrollBar) => {
                draw_scrollbar(&mut surface, rect, &child.scroll, child.enabled);
            }
            _ => {}
        }
    }
    if let Some(window) = windows.windows.get_mut(&hwnd) {
        window.paint = Some(surface);
        window.dirty = false;
    }
    true
}

/// Decode Windows-1252 text as one character per byte.
fn ansi_text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| char::from_u32(u32::from(wide_from_ansi(byte))).unwrap_or('\u{fffd}'))
        .collect()
}

/// Read a guest `SCROLLINFO`: the structure size and mask at offsets 0 and 4.
///
/// Returns the mask and the raw bytes, so the caller applies the fields once.
fn read_scroll_info(
    memory: &GuestMemory,
    address: u64,
) -> Result<(u32, [u8; SCROLLINFO_SIZE]), u32> {
    if address == 0 || !memory.can_read(address, SCROLLINFO_SIZE) {
        return Err(ERROR_NOACCESS);
    }
    let mut bytes = [0; SCROLLINFO_SIZE];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    let size = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    if size as usize != SCROLLINFO_SIZE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mask = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if mask & !SIF_ALL != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((mask, bytes))
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    _queues: &Arc<Mutex<MessageQueues>>,
) {
    // One owned handle keeps every closure independent of the caller.
    let state = Arc::clone(state);
    for symbol in ["BeginPaint", "GetDC"] {
        let paint_state = Arc::clone(&state);
        let paint_windows = Arc::clone(windows);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let hwnd = args.rcx;
                let mut table = paint_windows.lock().expect("guest windows");
                // Check the paint structure before painting or handing out a
                // context, so a bad pointer cannot leave a dangling handle.
                if symbol == "BeginPaint"
                    && (args.rdx == 0 || !memory.can_write(args.rdx, PAINTSTRUCT_SIZE))
                {
                    return paint_state.fail(teb, ERROR_NOACCESS, 0);
                }
                let Some(window) = table.windows.get(&hwnd) else {
                    return paint_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                };
                let (client_width, client_height) =
                    (window.rect.width.max(0), window.rect.height.max(0));
                if table.dcs.len() >= MAX_DCS {
                    return paint_state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
                }
                if !render(&mut table, hwnd) {
                    return paint_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                let dc = FIRST_DC + table.next_dc;
                table.next_dc = table.next_dc.wrapping_add(1);
                table.dcs.insert(dc, hwnd);
                if symbol == "BeginPaint" {
                    let mut paint = [0; PAINTSTRUCT_SIZE];
                    paint[..8].copy_from_slice(&dc.to_le_bytes());
                    paint[8..12].copy_from_slice(&1u32.to_le_bytes());
                    let mut rect = [0; RECT_SIZE];
                    for (index, value) in [0i32, 0, client_width, client_height]
                        .into_iter()
                        .enumerate()
                    {
                        rect[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    paint[16..32].copy_from_slice(&rect);
                    memory
                        .write_bytes(args.rdx, &paint)
                        .map_err(ExitReason::MemoryFault)?;
                }
                Ok(dc)
            },
        );
    }

    let end_state = Arc::clone(&state);
    let end_windows = Arc::clone(windows);
    registry.register_with_status(
        MODULE,
        "EndPaint",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let mut table = end_windows.lock().expect("guest windows");
            if !table.windows.contains_key(&args.rcx) {
                return end_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            // The device context lives in the paint structure at offset 0.
            let mut paint = [0; PAINTSTRUCT_SIZE];
            if args.rdx != 0 && memory.read_bytes(args.rdx, &mut paint).is_ok() {
                let dc = u64::from_le_bytes(paint[..8].try_into().unwrap());
                table.dcs.remove(&dc);
            }
            Ok(1)
        },
    );

    let release_windows = Arc::clone(windows);
    let release_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "ReleaseDC",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            let mut table = release_windows.lock().expect("guest windows");
            if args.rcx != 0 && !table.windows.contains_key(&args.rcx) {
                return release_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            match table.dcs.remove(&args.rdx) {
                Some(owner) if args.rcx == 0 || owner == args.rcx => Ok(1),
                _ => Ok(0),
            }
        },
    );

    let invalid_state = Arc::clone(&state);
    let invalid_windows = Arc::clone(windows);
    registry.register_with_status(
        MODULE,
        "InvalidateRect",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let mut table = invalid_windows.lock().expect("guest windows");
            if args.rcx == 0 {
                for window in table.windows.values_mut() {
                    window.dirty = true;
                }
                return Ok(1);
            }
            match table.windows.get_mut(&args.rcx) {
                Some(window) => {
                    window.dirty = true;
                    Ok(1)
                }
                None => invalid_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0),
            }
        },
    );

    let update_windows = Arc::clone(windows);
    let update_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "UpdateWindow",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let mut table = update_windows.lock().expect("guest windows");
            let Some(window) = table.windows.get(&args.rcx) else {
                return update_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            if window.dirty {
                let _ = render(&mut table, args.rcx);
            }
            Ok(1)
        },
    );

    let set_info_windows = Arc::clone(windows);
    let set_info_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "SetScrollInfo",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.r8 as u32 > SB_BOTH {
                return set_info_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let (mask, mut bytes) = match read_scroll_info(memory, args.rdx) {
                Ok(info) => info,
                Err(error) => return set_info_state.fail(teb, error, 0),
            };
            let mut table = set_info_windows.lock().expect("guest windows");
            let Some(window) = table.windows.get_mut(&args.rcx) else {
                return set_info_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            let value =
                |offset: usize| i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            let (minimum, maximum) = if mask & SIF_RANGE != 0 {
                (value(8), value(12))
            } else {
                window.scroll.range()
            };
            let page = if mask & SIF_PAGE != 0 {
                u32::try_from(value(16)).unwrap_or(0)
            } else {
                window.scroll.page()
            };
            if !window.scroll.set_range(minimum, maximum, page) {
                return set_info_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            if mask & SIF_POS != 0 {
                window.scroll.set_position(value(20));
            }
            let position = window.scroll.position();
            bytes[20..24].copy_from_slice(&position.to_le_bytes());
            bytes[24..28].copy_from_slice(&position.to_le_bytes());
            let _ = memory.write_bytes(args.rdx, &bytes);
            if args.r9 != 0 {
                // A scrollbar control lives inside its parent, so the parent
                // owns the surface that shows the new thumb.
                let parent = table
                    .windows
                    .get(&args.rcx)
                    .map_or(0, |window| window.parent);
                render(&mut table, if parent != 0 { parent } else { args.rcx });
            }
            Ok(position as i64 as u64)
        },
    );

    let get_info_windows = Arc::clone(windows);
    let get_info_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "GetScrollInfo",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rdx as u32 > SB_BOTH {
                return get_info_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let (mask, mut bytes) = match read_scroll_info(memory, args.r8) {
                Ok(info) => info,
                Err(error) => return get_info_state.fail(teb, error, 0),
            };
            let table = get_info_windows.lock().expect("guest windows");
            let Some(window) = table.windows.get(&args.rcx) else {
                return get_info_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            bytes[0..4].copy_from_slice(&(SCROLLINFO_SIZE as u32).to_le_bytes());
            bytes[4..8].copy_from_slice(&mask.to_le_bytes());
            let (minimum, maximum) = window.scroll.range();
            // Fill only the fields the caller asked for, as the mask defines.
            if mask & SIF_RANGE != 0 {
                bytes[8..12].copy_from_slice(&minimum.to_le_bytes());
                bytes[12..16].copy_from_slice(&maximum.to_le_bytes());
            }
            if mask & SIF_PAGE != 0 {
                bytes[16..20].copy_from_slice(&window.scroll.page().to_le_bytes());
            }
            if mask & SIF_POS != 0 {
                bytes[20..24].copy_from_slice(&window.scroll.position().to_le_bytes());
            }
            if mask & SIF_TRACKPOS != 0 {
                bytes[24..28].copy_from_slice(&window.scroll.position().to_le_bytes());
            }
            let _ = memory.write_bytes(args.r8, &bytes);
            Ok(1)
        },
    );

    let set_pos_windows = Arc::clone(windows);
    let set_pos_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "SetScrollPos",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            if args.rdx as u32 > SB_BOTH {
                return set_pos_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let position = args.r8 as i32;
            let redraw = args.r9 != 0;
            let mut table = set_pos_windows.lock().expect("guest windows");
            let Some(window) = table.windows.get_mut(&args.rcx) else {
                return set_pos_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            let previous = window.scroll.position();
            window.scroll.set_position(position);
            if redraw {
                let parent = table
                    .windows
                    .get(&args.rcx)
                    .map_or(0, |window| window.parent);
                render(&mut table, if parent != 0 { parent } else { args.rcx });
            }
            Ok(previous as i64 as u64)
        },
    );

    let get_pos_windows = Arc::clone(windows);
    let get_pos_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "GetScrollPos",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            if args.rdx as u32 > SB_BOTH {
                return get_pos_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            let table = get_pos_windows.lock().expect("guest windows");
            match table.windows.get(&args.rcx) {
                Some(window) => Ok(window.scroll.position() as i64 as u64),
                None => get_pos_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0),
            }
        },
    );

    let show_windows = Arc::clone(windows);
    let show_state = Arc::clone(&state);
    registry.register_with_status(
        MODULE,
        "ShowScrollBar",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            let bar = args.rdx as u32;
            let show = args.r8 != 0;
            if bar > SB_BOTH {
                return show_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let mut table = show_windows.lock().expect("guest windows");
            let Some(window) = table.windows.get_mut(&args.rcx) else {
                return show_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            let visible_changed = bar == SB_CTL || bar == SB_BOTH;
            if visible_changed {
                window.visible = show;
            }
            if visible_changed {
                // Hiding or showing a control changes the parent's pixels, so
                // the retained surface must be repainted to match.
                let parent = table
                    .windows
                    .get(&args.rcx)
                    .map_or(0, |window| window.parent);
                render(&mut table, if parent != 0 { parent } else { args.rcx });
            }
            Ok(1)
        },
    );
}
