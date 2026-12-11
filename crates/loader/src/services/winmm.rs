// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `winmm.dll` multimedia time, timer, joystick and wave-device
//! services.
//!
//! The multimedia clock reads the injected [`ServicesState`] clock, the same
//! monotone source as `GetTickCount`, so it advances only when guest time
//! advances. No host scheduler period, multimedia timer thread or physical
//! joystick is involved: hosts publish explicit controller snapshots, and due
//! timer callbacks run cooperatively from the guest's own time-service calls.
//!
//! This is a synthetic contract derived from the public `timeapi.h`,
//! `joystickapi.h` and `mmeapi.h` documentation. It has not been compared
//! with Windows, and it claims no game compatibility.

use super::events::TICKS_PER_MILLI;
use super::{ExitReason, ServicesState};
use crate::imports::{CallbackStart, CallbackStep, CallbackTask};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard};

mod mmio;
mod wave;
pub(crate) use mmio::*;
pub(crate) use wave::*;

type Outcome<T> = Result<T, ExitReason>;

/// `timeapi.h` `TIMERR_NOERROR`.
const TIMERR_NOERROR: u32 = 0;
/// `timeapi.h` `TIMERR_NOCANDO` (`TIMERR_BASE` 96 plus one).
const TIMERR_NOCANDO: u32 = 97;
/// `timeapi.h` `TIMERR_STRUCT` (`TIMERR_BASE` 96 plus 33).
const TIMERR_STRUCT: u32 = 129;
/// `mmsystem.h` `MMSYSERR_INVALPARAM` (`MMSYSERR_BASE` zero plus 11).
const MMSYSERR_INVALPARAM: u32 = 11;
/// `joystickapi.h` `JOYERR_NOERROR`.
const JOYERR_NOERROR: u32 = 0;
/// `joystickapi.h` `JOYERR_PARMS` (`JOYERR_BASE` 160 plus five).
const JOYERR_PARMS: u32 = 165;
/// `joystickapi.h` `JOYERR_UNPLUGGED` (`JOYERR_BASE` 160 plus seven).
const JOYERR_UNPLUGGED: u32 = 167;

/// `timeapi.h` `TIME_MS`, the only `MMTIME` format Xenora answers.
const TIME_MS: u32 = 1;
/// `sizeof(MMTIME)`: the `UINT wType` and its four-byte union.
const MMTIME_BYTES: u32 = 8;
/// `sizeof(TIMECAPS)`: two `UINT` fields.
const TIMECAPS_BYTES: u32 = 8;
/// The accepted `timeBeginPeriod` range, written to `TIMECAPS`.
const PERIOD_MIN: u32 = 1;
const PERIOD_MAX: u32 = 65_535;

/// `timeapi.h` `TIME_PERIODIC`; `TIME_ONESHOT` is zero.
const TIME_PERIODIC: u32 = 0x0000_0001;
/// `timeapi.h` `TIME_CALLBACK_FUNCTION`; the value is zero.
const TIME_CALLBACK_FUNCTION: u32 = 0x0000_0000;
/// Event-object callbacks, which Xenora does not model.
const TIME_CALLBACK_EVENT_SET: u32 = 0x0000_0010;
const TIME_CALLBACK_EVENT_PULSE: u32 = 0x0000_0020;
/// `timeapi.h` `TIME_KILL_SYNCHRONOUS`: killing is already synchronous.
const TIME_KILL_SYNCHRONOUS: u32 = 0x0000_0100;
/// The bounded delay range and live timer count Xenora accepts. Windows
/// requires the delay to lie in the timer's supported range without
/// publishing a fixed maximum; 65535 is the largest 16-bit event delay.
const MAX_EVENT_DELAY: u32 = 65_535;
const MAX_TIMERS: usize = 16;

/// The host-published joystick slots, `JOYSTICKID1` through
/// `JOYSTICKID4`. `joystickapi.h` accepts identifiers up to 15; Xenora
/// models four, matching its XInput slots.
const JOYSTICKS: usize = 4;
/// `sizeof(JOYINFOEX)`: thirteen `DWORD` fields.
const JOYINFOEX_BYTES: u32 = 52;
/// The center of each joystick axis and of the point-of-view control.
const JOY_CENTER: u32 = 0x7fff;
const JOY_POVCENTERED: u32 = 0xffff;
/// The `JOY_RETURN*` flags Xenora answers; `JOY_RETURNALL` sets every one
/// except `JOY_RETURNRAWDATA`.
const JOY_RETURNX: u32 = 0x0000_0001;
const JOY_RETURNY: u32 = 0x0000_0002;
const JOY_RETURNZ: u32 = 0x0000_0004;
const JOY_RETURNR: u32 = 0x0000_0008;
const JOY_RETURNU: u32 = 0x0000_0010;
const JOY_RETURNV: u32 = 0x0000_0020;
const JOY_RETURNPOV: u32 = 0x0000_0040;
const JOY_RETURNBUTTONS: u32 = 0x0000_0080;
const JOY_RETURNALL: u32 = 0x0000_00ff;

/// One host-supplied joystick snapshot in documented joystick units.
///
/// Axis positions run from zero through 65535, buttons use the documented
/// bit field, and `point_of_view` is `JOY_POVCENTERED` or an angle in
/// hundredths of a degree. No deadzone or centering transform is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoystickState {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub r: u32,
    pub u: u32,
    pub v: u32,
    pub buttons: u32,
    pub point_of_view: u32,
}

impl Default for JoystickState {
    /// A centered stick with no button pressed.
    fn default() -> Self {
        Self {
            x: JOY_CENTER,
            y: JOY_CENTER,
            z: JOY_CENTER,
            r: JOY_CENTER,
            u: JOY_CENTER,
            v: JOY_CENTER,
            buttons: 0,
            point_of_view: JOY_POVCENTERED,
        }
    }
}

/// A live multimedia timer on the injected guest clock.
#[derive(Clone, Copy)]
struct MultimediaTimer {
    /// The interval of a periodic timer; `None` for a one-shot timer.
    period: Option<u32>,
    procedure: u64,
    user: u64,
    next_due: u64,
}

/// The process-wide multimedia timer, period and joystick state.
///
/// Multimedia timers are process-wide, not per-thread, exactly as Windows
/// documents them. The balanced period counts model the requirement that
/// every `timeBeginPeriod` match a `timeEndPeriod`.
#[derive(Default)]
pub(crate) struct WinmmState {
    periods: BTreeMap<u32, u32>,
    timers: BTreeMap<u32, MultimediaTimer>,
    next_timer_id: u32,
    joysticks: [Option<JoystickState>; JOYSTICKS],
    wave: wave::WaveState,
    mmio: mmio::MmioState,
}

impl WinmmState {
    fn begin_period(&mut self, period: u32) {
        *self.periods.entry(period).or_default() += 1;
    }

    /// End one begin. Returns false when the period was not active, so the
    /// caller answers `TIMERR_NOCANDO`.
    fn end_period(&mut self, period: u32) -> bool {
        match self.periods.get_mut(&period) {
            Some(count) if *count > 1 => {
                *count -= 1;
                true
            }
            Some(_) => self.periods.remove(&period).is_some(),
            None => false,
        }
    }

    /// Insert a timer and answer its identifier, or `None` when the table is
    /// full.
    fn insert_timer(
        &mut self,
        delay: u32,
        period: Option<u32>,
        procedure: u64,
        user: u64,
        now: u64,
    ) -> Option<u32> {
        if self.timers.len() >= MAX_TIMERS {
            return None;
        }
        let mut id = self.next_timer_id.max(1);
        while self.timers.contains_key(&id) {
            id = id.wrapping_add(1).max(1);
        }
        self.next_timer_id = id.wrapping_add(1).max(1);
        self.timers.insert(
            id,
            MultimediaTimer {
                period,
                procedure,
                user,
                next_due: now.saturating_add(u64::from(delay) * TICKS_PER_MILLI),
            },
        );
        Some(id)
    }

    /// Remove and answer the oldest due timer, rescheduling a periodic one
    /// from the current clock reading. A timer never queues two callbacks.
    fn take_due(&mut self, now: u64) -> Option<(u32, u64, u64)> {
        let (&id, timer) = self
            .timers
            .iter()
            .filter(|(_, timer)| timer.next_due <= now)
            .min_by_key(|(_, timer)| timer.next_due)?;
        let procedure = timer.procedure;
        let user = timer.user;
        match timer.period {
            Some(period) => {
                if let Some(timer) = self.timers.get_mut(&id) {
                    timer.next_due = now.saturating_add(u64::from(period) * TICKS_PER_MILLI);
                }
            }
            None => {
                self.timers.remove(&id);
            }
        }
        Some((id, procedure, user))
    }
}

impl ServicesState {
    /// The process-wide multimedia period, timer and joystick state.
    pub(crate) fn winmm(&self) -> MutexGuard<'_, WinmmState> {
        self.winmm.lock().expect("winmm state")
    }

    /// Replace one host-supplied joystick snapshot. `None` disconnects the
    /// slot, so position queries answer `JOYERR_UNPLUGGED`. Returns false
    /// for an identifier outside the four modeled slots.
    pub fn set_joystick(&self, id: u32, state: Option<JoystickState>) -> bool {
        if id as usize >= JOYSTICKS {
            return false;
        }
        self.winmm().joysticks[id as usize] = state;
        true
    }
}

/// `timeGetTime`: the injected clock in milliseconds, monotone modulo
/// 2^32, after delivering every due multimedia timer callback.
pub(crate) fn time_get_time(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
) -> Result<CallbackStart, ExitReason> {
    let clock = Arc::clone(state);
    pump(
        state,
        memory,
        scratch,
        Box::new(move || u64::from(clock.uptime_millis() as u32)),
    )
}

/// `timeGetSystemTime`: the documented `MMTIME` with `wType` `TIME_MS`,
/// after delivering due multimedia timer callbacks. A buffer smaller than
/// `MMTIME` is refused with `TIMERR_STRUCT`, a deliberate stricter
/// differential (Windows and Wine return zero for any size); a larger buffer
/// still receives the eight documented bytes.
pub(crate) fn time_get_system_time(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    time: u64,
    size: u32,
) -> Result<CallbackStart, ExitReason> {
    if size < MMTIME_BYTES {
        return Ok(CallbackStart::Return(u64::from(TIMERR_STRUCT)));
    }
    let mut bytes = [0u8; MMTIME_BYTES as usize];
    bytes[0..4].copy_from_slice(&TIME_MS.to_le_bytes());
    bytes[4..8].copy_from_slice(&(state.uptime_millis() as u32).to_le_bytes());
    memory
        .write_bytes(time, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    pump(
        state,
        memory,
        scratch,
        Box::new(|| u64::from(TIMERR_NOERROR)),
    )
}

/// `timeGetDevCaps`: the timeapi.h `TIMECAPS` of the synthetic timer
/// device, whose resolution runs from one through 1000 milliseconds. A null
/// or too-small `TIMECAPS` is refused with `TIMERR_NOCANDO`.
pub(crate) fn time_get_dev_caps(
    context: &mut ServiceContext<'_>,
    caps: u64,
    size: u32,
) -> Outcome<u32> {
    if caps == 0 || size < TIMECAPS_BYTES {
        return Ok(TIMERR_NOCANDO);
    }
    let mut bytes = [0u8; TIMECAPS_BYTES as usize];
    bytes[0..4].copy_from_slice(&PERIOD_MIN.to_le_bytes());
    bytes[4..8].copy_from_slice(&PERIOD_MAX.to_le_bytes());
    context
        .memory
        .write_bytes(caps, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(TIMERR_NOERROR)
}

/// `timeBeginPeriod`: record one balanced period request. The host
/// scheduler is not touched.
pub(crate) fn time_begin_period(context: &mut ServiceContext<'_>, period: u32) -> Outcome<u32> {
    if !(PERIOD_MIN..=PERIOD_MAX).contains(&period) {
        return Ok(TIMERR_NOCANDO);
    }
    context.state.winmm().begin_period(period);
    Ok(TIMERR_NOERROR)
}

/// `timeEndPeriod`: end one balanced period request, failing when the
/// period was not begun.
pub(crate) fn time_end_period(context: &mut ServiceContext<'_>, period: u32) -> Outcome<u32> {
    if !(PERIOD_MIN..=PERIOD_MAX).contains(&period) {
        return Ok(TIMERR_NOCANDO);
    }
    if context.state.winmm().end_period(period) {
        Ok(TIMERR_NOERROR)
    } else {
        Ok(TIMERR_NOCANDO)
    }
}

/// `timeSetEvent`: start a one-shot or periodic function timer. Event-object
/// callbacks are not modelled, and the timer table is bounded. The callback
/// pointer is not pre-validated: like Windows, a callback that is not
/// executable guest code faults the guest when the timer fires.
pub(crate) fn time_set_event(
    context: &mut ServiceContext<'_>,
    delay: u32,
    _resolution: u32,
    procedure: u64,
    user: u64,
    flags: u32,
) -> Outcome<u32> {
    let known =
        TIME_PERIODIC | TIME_CALLBACK_EVENT_SET | TIME_CALLBACK_EVENT_PULSE | TIME_KILL_SYNCHRONOUS;
    if !(1..=MAX_EVENT_DELAY).contains(&delay) || flags & !known != 0 {
        return Ok(0);
    }
    if flags & (TIME_CALLBACK_EVENT_SET | TIME_CALLBACK_EVENT_PULSE) != TIME_CALLBACK_FUNCTION {
        return Ok(0);
    }
    let period = (flags & TIME_PERIODIC != 0).then_some(delay);
    let now = context.state.clock.performance_count();
    let id = context
        .state
        .winmm()
        .insert_timer(delay, period, procedure, user, now);
    Ok(id.unwrap_or(0))
}

/// `timeKillEvent`: destroy a live timer, answering `MMSYSERR_INVALPARAM`
/// for an identifier no live timer holds.
pub(crate) fn time_kill_event(context: &mut ServiceContext<'_>, id: u32) -> Outcome<u32> {
    if context.state.winmm().timers.remove(&id).is_some() {
        Ok(TIMERR_NOERROR)
    } else {
        Ok(MMSYSERR_INVALPARAM)
    }
}

/// `joyGetPosEx`: the documented `JOYINFOEX` subset selected by `dwFlags`.
/// Members outside the requested supported flags are zero, as documented.
/// `dwButtonNumber` counts the pressed buttons, as Wine reports it; the
/// documentation does not define it when several buttons are pressed.
pub(crate) fn joy_get_pos_ex(context: &mut ServiceContext<'_>, id: u32, info: u64) -> Outcome<u32> {
    if info == 0 {
        return Ok(MMSYSERR_INVALPARAM);
    }
    let size = context
        .memory
        .read_u32(info)
        .map_err(ExitReason::MemoryFault)?;
    let flags = context
        .memory
        .read_u32(info + 4)
        .map_err(ExitReason::MemoryFault)?;
    if size < JOYINFOEX_BYTES || flags == 0 {
        return Ok(MMSYSERR_INVALPARAM);
    }
    if id as usize >= JOYSTICKS {
        return Ok(JOYERR_PARMS);
    }
    let Some(snapshot) = context.state.winmm().joysticks[id as usize] else {
        return Ok(JOYERR_UNPLUGGED);
    };
    let requested = flags & JOY_RETURNALL;
    let mut bytes = [0u8; JOYINFOEX_BYTES as usize];
    let mut put = |offset: usize, value: u32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(0, size);
    put(4, flags);
    for (flag, offset, value) in [
        (JOY_RETURNX, 8, snapshot.x),
        (JOY_RETURNY, 12, snapshot.y),
        (JOY_RETURNZ, 16, snapshot.z),
        (JOY_RETURNR, 20, snapshot.r),
        (JOY_RETURNU, 24, snapshot.u),
        (JOY_RETURNV, 28, snapshot.v),
        (JOY_RETURNBUTTONS, 32, snapshot.buttons),
        (JOY_RETURNPOV, 40, snapshot.point_of_view),
    ] {
        if requested & flag != 0 {
            put(offset, value);
        }
    }
    if requested & JOY_RETURNBUTTONS != 0 {
        put(36, snapshot.buttons.count_ones());
    }
    drop(put);
    context
        .memory
        .write_bytes(info, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(JOYERR_NOERROR)
}

/// `waveOutGetNumDevs`: one synthetic stereo output device.
pub(crate) fn wave_out_get_num_devs(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(1)
}

/// `waveInGetNumDevs`: one synthetic capture device.
pub(crate) fn wave_in_get_num_devs(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(1)
}

/// `midiOutGetNumDevs`: no MIDI output device class is modelled.
pub(crate) fn midi_out_get_num_devs(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(0)
}

/// `midiInGetNumDevs`: no MIDI input device class is modelled.
pub(crate) fn midi_in_get_num_devs(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(0)
}

/// `auxGetNumDevs`: no auxiliary audio device class is modelled.
pub(crate) fn aux_get_num_devs(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(0)
}

struct TimerCallback {
    state: Arc<ServicesState>,
    scratch: u64,
    answer: Option<Box<dyn FnOnce() -> u64 + Send>>,
}

impl CallbackTask for TimerCallback {
    fn resume(
        &mut self,
        _: u64,
        _: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let now = self.state.clock.performance_count();
        let next = self.state.winmm().take_due(now);
        let Some((id, procedure, user)) = next else {
            return Ok(CallbackStep::Return(
                self.answer.take().map_or(0, |answer| answer()),
            ));
        };
        // `dw2`, the fifth Win64 argument, is always zero: it sits in the
        // stack slot just above the callback's home space.
        memory
            .write_u64(self.scratch, 0)
            .map_err(ExitReason::MemoryFault)?;
        Ok(CallbackStep::Call {
            entry: procedure,
            args: [u64::from(id), u64::from(TIME_CALLBACK_FUNCTION), user, 0],
        })
    }
}

/// Deliver the oldest due multimedia timer callback, or answer `answer`
/// when none is due. `answer` runs after the callbacks, so a time query
/// reads the clock once every due callback has run.
fn pump(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    scratch: u64,
    answer: Box<dyn FnOnce() -> u64 + Send>,
) -> Result<CallbackStart, ExitReason> {
    let now = state.clock.performance_count();
    let next = state.winmm().take_due(now);
    let Some((id, procedure, user)) = next else {
        return Ok(CallbackStart::Return(answer()));
    };
    memory
        .write_u64(scratch, 0)
        .map_err(ExitReason::MemoryFault)?;
    Ok(CallbackStart::Call {
        task: Box::new(TimerCallback {
            state: Arc::clone(state),
            scratch,
            answer: Some(answer),
        }),
        entry: procedure,
        args: [u64::from(id), u64::from(TIME_CALLBACK_FUNCTION), user, 0],
    })
}
