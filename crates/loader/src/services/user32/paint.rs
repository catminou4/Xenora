// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic client update regions and window device-context leases.

use super::geometry::{Rect, client_rect, client_view, read_rect, write_rect};
use super::windows::{Window, refuse};
use super::{
    ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE, ERROR_NOACCESS, ERROR_NOT_SUPPORTED,
    ServicesState,
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
type Outcome<T> = Result<T, ExitReason>;
use crate::services::gdi32::{
    self,
    region::{Mode, Region},
};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) const WM_PAINT: u32 = 0x000f;
const WM_ERASEBKGND: u64 = 0x0014;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const PAINTSTRUCT_SIZE: usize = 72;

#[derive(Default)]
pub(super) struct PaintState {
    pub region: Region,
    erase: bool,
    generation: u64,
    active: Option<(u64, u64)>,
    leases: BTreeMap<u64, u32>,
    pub internal: bool,
}

impl PaintState {
    pub fn clear(&mut self) {
        self.region = Region::default();
        self.erase = false;
        self.generation = self.generation.wrapping_add(1);
    }

    fn invalidate(&mut self, region: &Region, erase: bool) -> Result<(), u32> {
        self.region = self
            .region
            .combine(region, Mode::Or)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        self.erase |= erase && !region.is_empty();
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    fn validate(&mut self, region: &Region) -> Result<(), u32> {
        self.region = self
            .region
            .combine(region, Mode::Diff)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        self.erase &= !self.region.is_empty();
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }
}

fn as_array(rect: Rect) -> [i32; 4] {
    [rect.left, rect.top, rect.right, rect.bottom]
}

fn client_region(window: &Window) -> Result<Region, u32> {
    Region::rect(as_array(client_rect(window))).ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

fn update_region(
    state: &ServicesState,
    window: &Window,
    memory: &GuestMemory,
    rect: u64,
    rgn: u64,
) -> Result<Region, u32> {
    let client = client_region(window)?;
    let requested = if rgn != 0 {
        gdi32::region_snapshot(state, rgn).ok_or(ERROR_INVALID_HANDLE)?
    } else if rect != 0 {
        let rect = read_rect(memory, rect)?;
        // Empty or inverted RECTs have no invalid area.
        if rect.left >= rect.right || rect.top >= rect.bottom {
            return Ok(Region::default());
        }
        Region::rect(as_array(rect)).ok_or(ERROR_NOT_ENOUGH_MEMORY)?
    } else {
        return Ok(client);
    };
    requested
        .combine(&client, Mode::And)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

pub(super) fn resized(state: &ServicesState, hwnd: u64, window: &mut Window, repaint: bool) {
    if !gdi32::resize_window(
        state,
        hwnd,
        window.rect.width() as u32,
        window.rect.height() as u32,
    ) {
        window.paint.leases.clear();
        window.paint.active = None;
    }
    if let Ok(client) = client_region(window) {
        if repaint && window.visible {
            window.paint.region = client;
            window.paint.erase = !window.paint.region.is_empty();
        } else if let Some(clipped) = window.paint.region.combine(&client, Mode::And) {
            window.paint.region = clipped;
            window.paint.erase &= !window.paint.region.is_empty();
        }
        window.paint.generation = window.paint.generation.wrapping_add(1);
    }
}

fn acquire(
    state: &ServicesState,
    hwnd: u64,
    window: &Window,
    clip: Option<Region>,
    whole_window: bool,
) -> Result<u64, u32> {
    let width = window.rect.width();
    let height = window.rect.height();
    let view = if whole_window {
        [0, 0, width, height]
    } else {
        client_view(window)
    };
    gdi32::acquire_window_dc(state, hwnd, width as u32, height as u32, view, clip)
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

fn paint_bytes(dc: u64, erase: bool, region: &Region) -> [u8; PAINTSTRUCT_SIZE] {
    let mut bytes = [0; PAINTSTRUCT_SIZE];
    bytes[..8].copy_from_slice(&dc.to_le_bytes());
    bytes[8..12].copy_from_slice(&u32::from(erase).to_le_bytes());
    for (index, value) in region.bounds().into_iter().enumerate() {
        bytes[12 + index * 4..16 + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

struct ReturnPaint;

impl CallbackTask for ReturnPaint {
    fn resume(&mut self, _: u64, _: u64, _: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        Ok(CallbackStep::Return(1))
    }
}

fn start_paint(hwnd: u64, window: &mut Window) -> CallbackStart {
    if window.paint.region.is_empty() && !window.paint.internal {
        CallbackStart::Return(1)
    } else {
        window.paint.internal = false;
        CallbackStart::Call {
            task: Box::new(ReturnPaint),
            entry: window.wndproc,
            args: [hwnd, u64::from(WM_PAINT), 0, 0],
        }
    }
}

struct EraseTask {
    state: Arc<ServicesState>,
    hwnd: u64,
    dc: u64,
    generation: u64,
    paintstruct: Option<u64>,
    answer: u64,
    keep_lease: bool,
    recover_region: Option<Region>,
}

impl Drop for EraseTask {
    fn drop(&mut self) {
        if self.keep_lease {
            return;
        }
        // Match the lock order of acquisition, resizing and destruction.
        // No service locks are held while the guest callback itself runs.
        let mut windows = self.state.user32_windows.lock().expect("guest windows");
        if let Some(paintstruct) = self.paintstruct {
            if let Some(window) = windows.get_mut(self.hwnd)
                && window.paint.active == Some((paintstruct, self.dc))
            {
                gdi32::release_window_dc(&self.state, self.hwnd, self.dc);
                window.paint.active = None;
                if let Some(region) = self.recover_region.take() {
                    let _ = window.paint.invalidate(&region, true);
                }
            }
        } else {
            gdi32::release_window_dc(&self.state, self.hwnd, self.dc);
        }
    }
}

impl CallbackTask for EraseTask {
    fn resume(
        &mut self,
        result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(address) = self.paintstruct {
            if memory
                .write_u32(address + 8, u32::from(result == 0))
                .is_err()
            {
                self.state.set_last_error(teb, ERROR_NOACCESS);
                return Ok(CallbackStep::Return(0));
            }
            let windows = self.state.user32_windows.lock().expect("guest windows");
            if windows
                .get(self.hwnd)
                .is_none_or(|window| window.paint.active != Some((address, self.dc)))
            {
                self.state.set_last_error(teb, ERROR_INVALID_WINDOW_HANDLE);
                return Ok(CallbackStep::Return(0));
            }
            self.keep_lease = true;
        } else if result != 0 {
            let mut windows = self.state.user32_windows.lock().expect("guest windows");
            if let Some(window) = windows.get_mut(self.hwnd)
                && window.paint.generation == self.generation
            {
                window.paint.erase = false;
            }
        }
        Ok(CallbackStep::Return(self.answer))
    }
}

fn erase_callback(
    state: &Arc<ServicesState>,
    hwnd: u64,
    window: &Window,
    dc: u64,
    paintstruct: Option<u64>,
    answer: u64,
    recover_region: Option<Region>,
) -> CallbackStart {
    CallbackStart::Call {
        task: Box::new(EraseTask {
            state: Arc::clone(state),
            hwnd,
            dc,
            generation: window.paint.generation,
            paintstruct,
            answer,
            keep_lease: false,
            recover_region,
        }),
        entry: window.wndproc,
        args: [hwnd, WM_ERASEBKGND, dc, 0],
    }
}

fn outcome<T>(context: &ServiceContext<'_>, result: Result<T, u32>, failure: T) -> Outcome<T> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            context.state.set_last_error(context.teb, error);
            Ok(failure)
        }
    }
}

fn change_update_region(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    rect: u64,
    rgn: u64,
    invalidate: bool,
    erase: bool,
) -> Outcome<bool> {
    let result = (|| {
        let mut windows = context.state.user32_windows.lock().expect("guest windows");
        let window = windows.get_mut(hwnd).ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
        let update = update_region(context.state, window, context.memory, rect, rgn)?;
        if invalidate {
            window.paint.invalidate(&update, erase)?;
        } else {
            window.paint.validate(&update)?;
        }
        Ok(true)
    })();
    if invalidate && result.is_ok() {
        context.state.wake_blocked();
    }
    outcome(context, result, false)
}

pub(crate) fn invalidate_rect(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    rect: u64,
    erase: bool,
) -> Outcome<bool> {
    change_update_region(context, hwnd, rect, 0, true, erase)
}
pub(crate) fn invalidate_rgn(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    region: u64,
    erase: bool,
) -> Outcome<bool> {
    change_update_region(context, hwnd, 0, region, true, erase)
}
pub(crate) fn validate_rect(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    rect: u64,
) -> Outcome<bool> {
    change_update_region(context, hwnd, rect, 0, false, false)
}
pub(crate) fn validate_rgn(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    region: u64,
) -> Outcome<bool> {
    change_update_region(context, hwnd, 0, region, false, false)
}

fn query_update(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    hwnd: u64,
    output: u64,
    erase: bool,
    region: bool,
) -> CallbackStart {
    let mut windows = state.user32_windows.lock().expect("guest windows");
    let window = match windows.owned_window(hwnd, state.thread_id_of(teb)) {
        Ok(window) => window,
        Err(error) => return refuse(state, teb, error),
    };
    let answer = if region {
        if !gdi32::replace_region(state, output, window.paint.region.clone()) {
            return refuse(state, teb, ERROR_INVALID_HANDLE);
        }
        window.paint.region.class() as u64
    } else {
        let [left, top, right, bottom] = window.paint.region.bounds();
        if output != 0
            && let Err(error) = write_rect(
                memory,
                output,
                &Rect {
                    left,
                    top,
                    right,
                    bottom,
                },
            )
        {
            return refuse(state, teb, error);
        }
        u64::from(!window.paint.region.is_empty())
    };
    if !erase || !window.paint.erase || window.paint.region.is_empty() {
        return CallbackStart::Return(answer);
    }
    let dc = match acquire(
        state,
        hwnd,
        window,
        Some(window.paint.region.clone()),
        false,
    ) {
        Ok(dc) => dc,
        Err(error) => return refuse(state, teb, error),
    };
    erase_callback(state, hwnd, window, dc, None, answer, None)
}

pub(crate) fn get_update_rect(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    hwnd: u64,
    rect: u64,
    erase: bool,
) -> Result<CallbackStart, ExitReason> {
    Ok(query_update(state, memory, teb, hwnd, rect, erase, false))
}
pub(crate) fn get_update_rgn(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    hwnd: u64,
    region: u64,
    erase: bool,
) -> Result<CallbackStart, ExitReason> {
    Ok(query_update(state, memory, teb, hwnd, region, erase, true))
}

pub(crate) fn get_dc(context: &mut ServiceContext<'_>, hwnd: u64) -> Outcome<u64> {
    get_dc_ex(context, hwnd, 0, 0)
}

pub(crate) fn get_window_dc(context: &mut ServiceContext<'_>, hwnd: u64) -> Outcome<u64> {
    get_dc_ex(context, hwnd, 0, 1)
}

pub(crate) fn get_dc_ex(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    hrgn: u64,
    flags: u32,
) -> Outcome<u64> {
    const DCX_WINDOW: u32 = 0x1;
    const DCX_CACHE: u32 = 0x2;
    const DCX_EXCLUDERGN: u32 = 0x40;
    const DCX_INTERSECTRGN: u32 = 0x80;
    const SUPPORTED: u32 = DCX_WINDOW | DCX_CACHE | DCX_EXCLUDERGN | DCX_INTERSECTRGN;
    let result = (|| {
        let owner = context.state.thread_id_of(context.teb);
        let mut windows = context.state.user32_windows.lock().expect("guest windows");
        let window = windows.get_mut(hwnd).ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
        if flags & !SUPPORTED != 0
            || flags & (DCX_EXCLUDERGN | DCX_INTERSECTRGN) == DCX_EXCLUDERGN | DCX_INTERSECTRGN
        {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let whole = flags & DCX_WINDOW != 0;
        let transfer_region = flags & (DCX_EXCLUDERGN | DCX_INTERSECTRGN) != 0;
        let clip = if transfer_region {
            let region = gdi32::region_snapshot(context.state, hrgn).ok_or(ERROR_INVALID_HANDLE)?;
            let extent = if whole {
                Region::rect([0, 0, window.rect.width(), window.rect.height()])
                    .ok_or(ERROR_NOT_ENOUGH_MEMORY)?
            } else {
                client_region(window)?
            };
            let mode = if flags & DCX_EXCLUDERGN != 0 {
                Mode::Diff
            } else {
                Mode::And
            };
            Some(
                extent
                    .combine(&region, mode)
                    .ok_or(ERROR_NOT_ENOUGH_MEMORY)?,
            )
        } else {
            None
        };
        let dc = acquire(context.state, hwnd, window, clip, whole)?;
        // The system owns hrgnClip following successful GetDCEx with either
        // region flag. Keep its copied clip in the DC; retire the guest handle.
        if transfer_region && !gdi32::consume_region(context.state, hrgn) {
            gdi32::release_window_dc(context.state, hwnd, dc);
            return Err(ERROR_INVALID_HANDLE);
        }
        window.paint.leases.insert(dc, owner);
        Ok(dc)
    })();
    outcome(context, result, 0)
}

pub(crate) fn release_dc(context: &mut ServiceContext<'_>, hwnd: u64, dc: u64) -> Outcome<i32> {
    let result = (|| {
        let owner = context.state.thread_id_of(context.teb);
        let mut windows = context.state.user32_windows.lock().expect("guest windows");
        let window = windows.get_mut(hwnd).ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
        // ReleaseDC must run on the thread that acquired this regular DC.
        // BeginPaint and WM_ERASEBKGND leases are managed separately.
        if window.paint.leases.get(&dc) != Some(&owner) {
            return Err(ERROR_INVALID_HANDLE);
        }
        window.paint.leases.remove(&dc);
        Ok(i32::from(gdi32::release_window_dc(context.state, hwnd, dc)))
    })();
    outcome(context, result, 0)
}

pub(crate) fn begin_paint(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    hwnd: u64,
    paint: u64,
) -> Result<CallbackStart, ExitReason> {
    let mut windows = state.user32_windows.lock().expect("guest windows");
    let window = match windows.owned_window(hwnd, state.thread_id_of(teb)) {
        Ok(window) => window,
        Err(error) => return Ok(refuse(state, teb, error)),
    };
    if paint == 0 || !memory.can_write(paint, PAINTSTRUCT_SIZE) {
        return Ok(refuse(state, teb, ERROR_NOACCESS));
    }
    if window.paint.active.is_some() {
        return Ok(refuse(state, teb, ERROR_NOT_SUPPORTED));
    }
    let region = window.paint.region.clone();
    let erase = window.paint.erase && !region.is_empty();
    let dc = match acquire(state, hwnd, window, Some(region.clone()), false) {
        Ok(dc) => dc,
        Err(error) => return Ok(refuse(state, teb, error)),
    };
    if memory
        .write_bytes(paint, &paint_bytes(dc, erase, &region))
        .is_err()
    {
        gdi32::release_window_dc(state, hwnd, dc);
        return Ok(refuse(state, teb, ERROR_NOACCESS));
    }
    window.paint.clear();
    window.paint.internal = false;
    window.paint.active = Some((paint, dc));
    if erase {
        Ok(erase_callback(
            state,
            hwnd,
            window,
            dc,
            Some(paint),
            dc,
            Some(region),
        ))
    } else {
        Ok(CallbackStart::Return(dc))
    }
}

pub(crate) fn end_paint(context: &mut ServiceContext<'_>, hwnd: u64, paint: u64) -> Outcome<bool> {
    let result = (|| {
        let mut windows = context.state.user32_windows.lock().expect("guest windows");
        let window = windows.owned_window(hwnd, context.state.thread_id_of(context.teb))?;
        let mut bytes = [0; PAINTSTRUCT_SIZE];
        if paint == 0 || context.memory.read_bytes(paint, &mut bytes).is_err() {
            return Err(ERROR_NOACCESS);
        }
        let dc = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        if window.paint.active != Some((paint, dc))
            || !gdi32::release_window_dc(context.state, hwnd, dc)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        window.paint.active = None;
        Ok(true)
    })();
    outcome(context, result, false)
}

pub(crate) fn update_window(
    state: &Arc<ServicesState>,
    _memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    hwnd: u64,
) -> Result<CallbackStart, ExitReason> {
    let mut windows = state.user32_windows.lock().expect("guest windows");
    let window = match windows.owned_window(hwnd, state.thread_id_of(teb)) {
        Ok(window) => window,
        Err(error) => return Ok(refuse(state, teb, error)),
    };
    if window.paint.region.is_empty() {
        return Ok(CallbackStart::Return(1));
    }
    Ok(start_paint(hwnd, window))
}

#[allow(clippy::too_many_arguments)] // Public Win64 callback adapter ABI.
pub(crate) fn redraw_window(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    hwnd: u64,
    rect: u64,
    rgn: u64,
    flags: u32,
) -> Result<CallbackStart, ExitReason> {
    const RDW_INVALIDATE: u32 = 1;
    const RDW_INTERNALPAINT: u32 = 2;
    const RDW_ERASE: u32 = 4;
    const RDW_VALIDATE: u32 = 8;
    const RDW_NOINTERNALPAINT: u32 = 0x10;
    const RDW_NOERASE: u32 = 0x20;
    const RDW_NOCHILDREN: u32 = 0x40;
    const RDW_UPDATENOW: u32 = 0x100;
    const RDW_ERASENOW: u32 = 0x200;
    const SUPPORTED: u32 = RDW_INVALIDATE
        | RDW_INTERNALPAINT
        | RDW_ERASE
        | RDW_VALIDATE
        | RDW_NOINTERNALPAINT
        | RDW_NOERASE
        | RDW_NOCHILDREN
        | RDW_UPDATENOW
        | RDW_ERASENOW;
    if flags & !SUPPORTED != 0 {
        return Ok(refuse(state, teb, ERROR_NOT_SUPPORTED));
    }
    let mut windows = state.user32_windows.lock().expect("guest windows");
    let window = match windows.owned_window(hwnd, state.thread_id_of(teb)) {
        Ok(window) => window,
        Err(error) => return Ok(refuse(state, teb, error)),
    };
    if flags & (RDW_INVALIDATE | RDW_VALIDATE) != 0 {
        let update = match update_region(state, window, memory, rect, rgn) {
            Ok(update) => update,
            Err(error) => return Ok(refuse(state, teb, error)),
        };
        let result = if flags & RDW_INVALIDATE != 0 {
            window.paint.invalidate(&update, flags & RDW_ERASE != 0)
        } else {
            window.paint.validate(&update)
        };
        if let Err(error) = result {
            return Ok(refuse(state, teb, error));
        }
    }
    if flags & RDW_INTERNALPAINT != 0 {
        window.paint.internal = true;
    }
    if flags & RDW_NOINTERNALPAINT != 0 {
        window.paint.internal = false;
    }
    if flags & RDW_NOERASE != 0 {
        window.paint.erase = false;
    }
    if flags & RDW_UPDATENOW != 0 {
        return Ok(start_paint(hwnd, window));
    }
    if flags & RDW_ERASENOW != 0 && window.paint.erase && !window.paint.region.is_empty() {
        let dc = match acquire(
            state,
            hwnd,
            window,
            Some(window.paint.region.clone()),
            false,
        ) {
            Ok(dc) => dc,
            Err(error) => return Ok(refuse(state, teb, error)),
        };
        return Ok(erase_callback(state, hwnd, window, dc, None, 1, None));
    }
    drop(windows);
    state.wake_blocked();
    Ok(CallbackStart::Return(1))
}
