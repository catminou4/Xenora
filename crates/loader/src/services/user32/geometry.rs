// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic window geometry, metrics and the single primary monitor.
//!
//! There is no host surface. A window stores its window rectangle in screen
//! coordinates and derives the client rectangle from its style with fixed,
//! documented 96-DPI metrics: a 4-pixel sizing frame, a 1-pixel thin border
//! and a 20-pixel caption. The primary monitor is 1920x1080 at (0,0), and a
//! defaulted creation size is 1280x720. These are Xenora's synthetic values,
//! not measurements of a Windows desktop.

use super::windows::{Desktop, Window, WindowState, notify, refuse};
use super::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, MessageState, ServicesState,
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, ImportRegistry, ServiceStatus};
use crate::memory::GuestMemory;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MODULE: &str = super::MODULE;
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_HANDLE: u32 = 6;

const CW_USEDEFAULT: i32 = i32::MIN;
const DEFAULT_WIDTH: i32 = 1280;
const DEFAULT_HEIGHT: i32 = 720;
const SCREEN_WIDTH: i32 = 1920;
const SCREEN_HEIGHT: i32 = 1080;
const SIZING_FRAME: i32 = 4;
const THIN_BORDER: i32 = 1;
const CAPTION_HEIGHT: i32 = 20;
const SYNTHETIC_DPI: u32 = 96;
pub(super) const PRIMARY_MONITOR: u64 = 0x4d4f_4e49_0000_0001;
const MONITOR_INFO_SIZE: usize = 40;

const WS_CAPTION: u32 = 0x00c0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_BORDER: u32 = 0x0080_0000;
const WS_DLGFRAME: u32 = 0x0040_0000;

const WM_MOVE: u64 = 0x0003;
const WM_SIZE: u64 = 0x0005;
const SIZE_RESTORED: u64 = 0;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOREDRAW: u32 = 0x0008;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_NOSENDCHANGING: u32 = 0x0400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub(super) fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub(super) fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    fn encode(&self) -> [u8; 16] {
        let mut bytes = [0; 16];
        for (index, value) in [self.left, self.top, self.right, self.bottom]
            .into_iter()
            .enumerate()
        {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn decode(bytes: &[u8; 16]) -> Self {
        let at =
            |index: usize| i32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
        Self {
            left: at(0),
            top: at(1),
            right: at(2),
            bottom: at(3),
        }
    }
}

fn sizing_frame(style: u32) -> i32 {
    if style & WS_THICKFRAME != 0 {
        SIZING_FRAME
    } else if style & (WS_BORDER | WS_DLGFRAME) != 0 {
        THIN_BORDER
    } else {
        0
    }
}

fn caption(style: u32) -> i32 {
    if style & WS_CAPTION == WS_CAPTION {
        CAPTION_HEIGHT
    } else {
        0
    }
}

/// The `AdjustWindowRectEx` transformation of the synthetic metrics.
fn adjust(rect: &mut Rect, style: u32) {
    let frame = sizing_frame(style);
    rect.left = rect.left.saturating_sub(frame);
    rect.right = rect.right.saturating_add(frame);
    rect.bottom = rect.bottom.saturating_add(frame);
    rect.top = rect
        .top
        .saturating_sub(frame.saturating_add(caption(style)));
}

/// The client area of a window: its size minus the frame and caption, never
/// negative, always anchored at (0,0).
fn client_for(rect: &Rect, style: u32) -> Rect {
    let frame = sizing_frame(style);
    Rect {
        left: 0,
        top: 0,
        right: (rect.width() - 2 * frame).max(0),
        bottom: (rect.height() - 2 * frame - caption(style)).max(0),
    }
}

pub(super) fn client_rect(window: &Window) -> Rect {
    client_for(&window.rect, window.style)
}

/// Client view relative to the full window framebuffer.
pub(super) fn client_view(window: &Window) -> [i32; 4] {
    let frame = sizing_frame(window.style);
    let left = frame.min(window.rect.width());
    let top = (frame + caption(window.style)).min(window.rect.height());
    let rect = client_rect(window);
    [left, top, left + rect.width(), top + rect.height()]
}

pub(super) fn dxgi_client_extent(window: &Window) -> [u32; 2] {
    let rect = client_rect(window);
    [rect.width() as u32, rect.height() as u32]
}

/// Resize the live, caller-owned window to the requested client extent,
/// preserving its origin and frame metrics. The caller sends WM_SIZE before
/// returning from its own callback-driven service.
pub(super) fn dxgi_resize_client(
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    extent: [u32; 2],
) -> Result<Option<(u64, [u64; 4])>, u32> {
    let owner = state.thread_id_of(teb);
    let mut windows = state.user32_windows.lock().expect("guest windows");
    if windows.live_window(hwnd).is_none() {
        return Err(ERROR_INVALID_WINDOW_HANDLE);
    }
    let window = windows.owned_window(hwnd, owner)?;
    let [width, height] = extent;
    if dxgi_client_extent(window) == extent {
        return Ok(None);
    }
    let mut outer = creation_rect(0, 0, width as i32, height as i32)?;
    adjust(&mut outer, window.style);
    let rect = creation_rect(
        window.rect.left,
        window.rect.top,
        outer.width(),
        outer.height(),
    )?;
    window.rect = rect;
    super::paint::resized(state, hwnd, window, true);
    let entry = window.wndproc;
    drop(windows);
    state.wake_blocked();
    Ok(Some((
        entry,
        [
            hwnd,
            WM_SIZE,
            SIZE_RESTORED,
            pack(width as i32, height as i32),
        ],
    )))
}

/// Creation geometry. `CW_USEDEFAULT` for x selects the origin and ignores y;
/// for the width it selects the default 1280x720 size and ignores the height.
pub(super) fn creation_rect(x: i32, y: i32, width: i32, height: i32) -> Result<Rect, u32> {
    let (x, y) = if x == CW_USEDEFAULT { (0, 0) } else { (x, y) };
    let (width, height) = if width == CW_USEDEFAULT {
        (DEFAULT_WIDTH, DEFAULT_HEIGHT)
    } else {
        (width, height)
    };
    if width < 0 || height < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(Rect {
        left: x,
        top: y,
        right: x.checked_add(width).ok_or(ERROR_INVALID_PARAMETER)?,
        bottom: y.checked_add(height).ok_or(ERROR_INVALID_PARAMETER)?,
    })
}

pub(super) fn read_rect(memory: &GuestMemory, address: u64) -> Result<Rect, u32> {
    let mut bytes = [0; 16];
    if address == 0 || memory.read_bytes(address, &mut bytes).is_err() {
        return Err(ERROR_NOACCESS);
    }
    Ok(Rect::decode(&bytes))
}

pub(super) fn write_rect(memory: &mut GuestMemory, address: u64, rect: &Rect) -> Result<(), u32> {
    if address == 0 || !memory.can_write(address, 16) {
        return Err(ERROR_NOACCESS);
    }
    memory
        .write_bytes(address, &rect.encode())
        .map_err(|_| ERROR_NOACCESS)
}

/// MAKELPARAM: the low 16 bits of each coordinate.
fn pack(low: i32, high: i32) -> u64 {
    u64::from(((low as u32) & 0xffff) | (((high as u32) & 0xffff) << 16))
}

/// Apply a new window rectangle and report the changes to the procedure.
#[allow(clippy::too_many_arguments)]
fn set_rect(
    desktop: &Desktop,
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    rect: Rect,
    moving: bool,
    sizing: bool,
    repaint: bool,
) -> CallbackStart {
    let owner = state.thread_id_of(teb);
    let mut messages = VecDeque::new();
    {
        let mut windows = desktop.windows.lock().expect("guest windows");
        let window = match windows.owned_window(hwnd, owner) {
            Ok(window) => window,
            Err(error) => return refuse(state, teb, error),
        };
        let previous = window.rect;
        if moving && (rect.left != previous.left || rect.top != previous.top) {
            messages.push_back([WM_MOVE, 0, pack(rect.left, rect.top)]);
        }
        if sizing && (rect.width() != previous.width() || rect.height() != previous.height()) {
            let client = client_for(&rect, window.style);
            messages.push_back([
                WM_SIZE,
                SIZE_RESTORED,
                pack(client.width(), client.height()),
            ]);
        }
        window.rect = rect;
        if rect.width() != previous.width() || rect.height() != previous.height() {
            super::paint::resized(state, hwnd, window, repaint);
        }
    }
    state.wake_blocked();
    notify(desktop, hwnd, messages)
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    messages: &Arc<Mutex<MessageState>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        messages: Arc::clone(messages),
        state: Arc::clone(state),
    };

    for (symbol, client) in [("GetClientRect", true), ("GetWindowRect", false)] {
        let rect_windows = Arc::clone(windows);
        let rect_state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let windows = rect_windows.lock().expect("guest windows");
                let Some(window) = windows.get(args.rcx) else {
                    return rect_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                };
                let rect = if client {
                    client_rect(window)
                } else {
                    window.rect
                };
                match write_rect(memory, args.rdx, &rect) {
                    Ok(()) => Ok(1),
                    Err(error) => rect_state.fail(teb, error, 0),
                }
            },
        );
    }

    for (symbol, extended) in [("AdjustWindowRect", false), ("AdjustWindowRectEx", true)] {
        let adjust_state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                if args.r8 != 0 {
                    // The headless model has no menu to account for.
                    return adjust_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
                }
                let mut rect = match read_rect(memory, args.rcx) {
                    Ok(rect) => rect,
                    Err(error) => return adjust_state.fail(teb, error, 0),
                };
                // No extended style changes the synthetic frame.
                if extended {
                    let _ = args.r9;
                }
                adjust(&mut rect, args.rdx as u32);
                match write_rect(memory, args.rcx, &rect) {
                    Ok(()) => Ok(1),
                    Err(error) => adjust_state.fail(teb, error, 0),
                }
            },
        );
    }

    let move_desktop = desktop.clone();
    let move_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "MoveWindow",
        ServiceStatus::Partial,
        move |args, teb, memory, _| {
            // The repaint flag is accepted and ignored: nothing paints.
            let repaint = args.get(5, memory).map_err(ExitReason::MemoryFault)? as u32 != 0;
            let (x, y) = (args.rdx as u32 as i32, args.r8 as u32 as i32);
            let width = args.r9 as u32 as i32;
            let height = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32 as i32;
            // CW_USEDEFAULT has no meaning for MoveWindow.
            if x == CW_USEDEFAULT || width == CW_USEDEFAULT || width < 0 || height < 0 {
                return Ok(refuse(&move_state, teb, ERROR_INVALID_PARAMETER));
            }
            let (Some(right), Some(bottom)) = (x.checked_add(width), y.checked_add(height)) else {
                return Ok(refuse(&move_state, teb, ERROR_INVALID_PARAMETER));
            };
            let rect = Rect {
                left: x,
                top: y,
                right,
                bottom,
            };
            Ok(set_rect(
                &move_desktop,
                &move_state,
                teb,
                args.rcx,
                rect,
                true,
                true,
                repaint,
            ))
        },
    );

    let pos_desktop = desktop.clone();
    let pos_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "SetWindowPos",
        ServiceStatus::Partial,
        move |args, teb, memory, _| {
            let flags = args.get(6, memory).map_err(ExitReason::MemoryFault)? as u32;
            const SUPPORTED: u32 = SWP_NOSIZE
                | SWP_NOMOVE
                | SWP_NOZORDER
                | SWP_NOREDRAW
                | SWP_NOACTIVATE
                | SWP_NOSENDCHANGING;
            if flags & !SUPPORTED != 0 {
                // In particular SWP_SHOWWINDOW/SWP_HIDEWINDOW belong to
                // ShowWindow in this model, and there is no z-order to change.
                return Ok(refuse(&pos_state, teb, ERROR_NOT_SUPPORTED));
            }
            if flags & SWP_NOZORDER == 0 && !matches!(args.rdx, 0 | 1) {
                return Ok(refuse(&pos_state, teb, ERROR_NOT_SUPPORTED));
            }
            let (rect, moving, sizing) = {
                let windows = pos_desktop.windows.lock().expect("guest windows");
                let Some(window) = windows.get(args.rcx) else {
                    return Ok(refuse(&pos_state, teb, ERROR_INVALID_WINDOW_HANDLE));
                };
                let current = window.rect;
                let moving = flags & SWP_NOMOVE == 0;
                let sizing = flags & SWP_NOSIZE == 0;
                let (x, y) = if moving {
                    (args.r8 as u32 as i32, args.r9 as u32 as i32)
                } else {
                    (current.left, current.top)
                };
                let (width, height) = if sizing {
                    let width = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32 as i32;
                    let height =
                        args.get(5, memory).map_err(ExitReason::MemoryFault)? as u32 as i32;
                    (width, height)
                } else {
                    (current.width(), current.height())
                };
                if width < 0 || height < 0 {
                    return Ok(refuse(&pos_state, teb, ERROR_INVALID_PARAMETER));
                }
                let (Some(right), Some(bottom)) = (x.checked_add(width), y.checked_add(height))
                else {
                    return Ok(refuse(&pos_state, teb, ERROR_INVALID_PARAMETER));
                };
                (
                    Rect {
                        left: x,
                        top: y,
                        right,
                        bottom,
                    },
                    moving,
                    sizing,
                )
            };
            Ok(set_rect(
                &pos_desktop,
                &pos_state,
                teb,
                args.rcx,
                rect,
                moving,
                sizing,
                flags & SWP_NOREDRAW == 0,
            ))
        },
    );

    registry.register_with_status(
        MODULE,
        "GetSystemMetrics",
        ServiceStatus::Partial,
        move |args, _, _| {
            let value = match args.rcx as u32 {
                0 | 16 | 78 => SCREEN_WIDTH, // SM_CXSCREEN, SM_CXFULLSCREEN, SM_CXVIRTUALSCREEN
                1 | 17 | 79 => SCREEN_HEIGHT, // SM_CYSCREEN, SM_CYFULLSCREEN, SM_CYVIRTUALSCREEN
                4 => CAPTION_HEIGHT,         // SM_CYCAPTION
                5 | 7 => THIN_BORDER,        // SM_CXBORDER, SM_CXDLGFRAME
                6 | 8 => THIN_BORDER,        // SM_CYBORDER, SM_CYDLGFRAME
                32 | 33 => SIZING_FRAME,     // SM_CXSIZEFRAME, SM_CYSIZEFRAME
                76 | 77 => 0,                // SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN
                // An index outside the synthetic metric set answers zero.
                _ => 0,
            };
            Ok(value as u32 as u64)
        },
    );

    let dpi_windows = Arc::clone(windows);
    let dpi_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "GetDpiForWindow",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let windows = dpi_windows.lock().expect("guest windows");
            if windows.get(args.rcx).is_none() {
                return dpi_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            Ok(u64::from(SYNTHETIC_DPI))
        },
    );

    let monitor_windows = Arc::clone(windows);
    let monitor_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "MonitorFromWindow",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            let flags = args.rdx as u32;
            if flags > 2 {
                return monitor_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let windows = monitor_windows.lock().expect("guest windows");
            if windows.get(args.rcx).is_none() {
                // MONITOR_DEFAULTTONULL answers null for an invalid window.
                if flags == 0 {
                    return Ok(0);
                }
                return monitor_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            Ok(PRIMARY_MONITOR)
        },
    );

    for symbol in ["GetMonitorInfoA", "GetMonitorInfoW"] {
        let info_state = Arc::clone(state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                if args.rcx != PRIMARY_MONITOR {
                    return info_state.fail(teb, ERROR_INVALID_HANDLE, 0);
                }
                let mut bytes = [0; MONITOR_INFO_SIZE];
                if args.rdx == 0 || memory.read_bytes(args.rdx, &mut bytes[..4]).is_err() {
                    return info_state.fail(teb, ERROR_NOACCESS, 0);
                }
                if u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize != MONITOR_INFO_SIZE
                {
                    return info_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
                }
                if !memory.can_write(args.rdx, MONITOR_INFO_SIZE) {
                    return info_state.fail(teb, ERROR_NOACCESS, 0);
                }
                bytes[..4].copy_from_slice(&(MONITOR_INFO_SIZE as u32).to_le_bytes());
                let monitor = Rect {
                    left: 0,
                    top: 0,
                    right: SCREEN_WIDTH,
                    bottom: SCREEN_HEIGHT,
                }
                .encode();
                bytes[4..20].copy_from_slice(&monitor);
                // No taskbar is modeled: the work area equals the monitor.
                bytes[20..36].copy_from_slice(&monitor);
                bytes[36..40].copy_from_slice(&1u32.to_le_bytes()); // MONITORINFOF_PRIMARY
                if memory.write_bytes(args.rdx, &bytes).is_err() {
                    return info_state.fail(teb, ERROR_NOACCESS, 0);
                }
                Ok(1)
            },
        );
    }
}
