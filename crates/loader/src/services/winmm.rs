// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `winmm.dll` multimedia services: the multimedia clock, timers,
//! joysticks, wave devices, MIDI output, a mixer, MCI and `PlaySound`.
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
use crate::memory::{GuestMemory, MemoryError};
use crate::runtime::ServiceContext;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, MutexGuard};

pub(crate) mod mci;
pub(crate) mod midi;
pub(crate) mod mixer;
mod mmio;
pub(crate) mod playsound;
pub(crate) mod wav;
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
pub(crate) struct Winmm {
    periods: BTreeMap<u32, u32>,
    timers: BTreeMap<u32, MultimediaTimer>,
    next_timer_id: u32,
    joysticks: [Option<JoystickState>; JOYSTICKS],
    wave: wave::WaveState,
    mmio: mmio::MmioState,
    pub midi: Vec<Option<MidiStream>>,
    pub mixers: Vec<Option<()>>,
    pub devices: BTreeMap<u32, MciDevice>,
    pub next_device: u32,
    /// Rendered 48 kHz stereo frames waiting for the host.
    playback: VecDeque<f32>,
    /// Left and right volume, `0` to `65535`.
    pub left: u16,
    pub right: u16,
    pub mute: bool,
    /// How many messages each stream accepted, for the host diagnostics.
    pub midi_messages: u64,
}

impl Winmm {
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
    pub(crate) fn winmm(&self) -> MutexGuard<'_, Winmm> {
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

/// The audio half of the multimedia state: MIDI streams, mixers, MCI
/// devices and the queue of rendered device frames.
/// Output rate of the device queue, shared with the mixer of `xenora-audio`.
pub(crate) const DEVICE_RATE: u32 = 48_000;
/// Interleaved channels of the device queue.
pub(crate) const DEVICE_CHANNELS: usize = 2;
/// Longest sound the device queue accepts, in frames: ten seconds.
pub(crate) const MAX_DEVICE_FRAMES: usize = DEVICE_RATE as usize * 10;

/// `MMSYSERR_*` codes from `mmsystem.h`.
pub(crate) const MMSYSERR_NOERROR: u32 = 0;
pub(crate) const MMSYSERR_BADDEVICEID: u32 = 2;
pub(crate) const MMSYSERR_INVALHANDLE: u32 = 5;
pub(crate) const MMSYSERR_NOTSUPPORTED: u32 = 8;
pub(crate) const MMSYSERR_INVALFLAG: u32 = 10;

/// `WAVERR_*` codes from `mmsystem.h`.
pub(crate) const WAVERR_BADFORMAT: u32 = 32;

/// `MIDIERR_*` codes from `mmsystem.h`.
pub(crate) const MIDIERR_UNPREPARED: u32 = 64;
pub(crate) const MIDIERR_STILLPLAYING: u32 = 65;

/// `MIXERR_*` codes from `mmsystem.h`.
pub(crate) const MIXERR_INVALLINE: u32 = 1024;
pub(crate) const MIXERR_INVALCONTROL: u32 = 1025;
pub(crate) const MIXERR_INVALVALUE: u32 = 1026;

/// The one mixer device and the one MIDI output port.
pub(crate) const DEVICE_COUNT: u32 = 1;
/// `WAVE_MAPPER` and `MIDI_MAPPER`: the unsigned device identifier `-1`.
pub(crate) const MAPPER: u64 = 0xFFFF_FFFF;

/// A note the guest started and has not released.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ActiveNote {
    pub channel: u8,
    pub key: u8,
}

/// One open MIDI output stream.
#[derive(Clone, Debug, Default)]
pub(crate) struct MidiStream {
    /// Active notes, ordered by channel then key.
    pub notes: Vec<ActiveNote>,
    /// The program selected on each channel, `0` to `127`.
    pub programs: [u8; 16],
    /// The pitch wheel value of each channel, centred on `8192`.
    pub bends: [u16; 16],
    /// The 16-bit left and right volume words of the stream.
    pub volume: u32,
    /// Every short message the stream accepted, in order.
    pub messages: Vec<u32>,
    /// The system-exclusive payloads of the long messages, in order.
    pub exclusive: Vec<Vec<u8>>,
}

impl MidiStream {
    fn new() -> Self {
        Self {
            volume: u32::MAX,
            ..Self::default()
        }
    }

    /// Apply one short message. The caller has validated the status byte.
    pub(super) fn apply(&mut self, message: u32) {
        self.messages.push(message);
        let status = (message & 0xFF) as u8;
        let first = ((message >> 8) & 0x7F) as u8;
        let second = ((message >> 16) & 0x7F) as u8;
        let channel = usize::from(status & 0x0F);
        match status & 0xF0 {
            0x80 => self.release(channel, first),
            0x90 => {
                if second == 0 {
                    self.release(channel, first);
                } else {
                    self.press(channel, first);
                }
            }
            0xB0 => match first {
                // All sound off and all notes off are the documented controller
                // numbers 120 and 123.
                120 | 123 => self
                    .notes
                    .retain(|note| usize::from(note.channel) != channel),
                _ => {}
            },
            0xC0 => self.programs[channel] = first,
            0xE0 => self.bends[channel] = u16::from(first) | (u16::from(second) << 7),
            _ => {}
        }
    }

    fn press(&mut self, channel: usize, key: u8) {
        let note = ActiveNote {
            channel: channel as u8,
            key,
        };
        if !self.notes.contains(&note) {
            self.notes.push(note);
            self.notes.sort_unstable();
        }
    }

    fn release(&mut self, channel: usize, key: u8) {
        self.notes
            .retain(|note| note.channel != channel as u8 || note.key != key);
    }
}

/// What an open MCI device plays.
pub(crate) enum MciKind {
    /// A decoded wave file at the device rate, interleaved.
    Wave(Vec<f32>),
    /// A Standard MIDI File, kept for its tempo map only.
    Sequence { length_ms: u64 },
}

impl MciKind {
    pub(crate) fn length_ms(&self) -> u64 {
        match self {
            Self::Wave(pcm) => {
                (pcm.len() / DEVICE_CHANNELS) as u64 * 1_000 / u64::from(DEVICE_RATE)
            }
            Self::Sequence { length_ms } => *length_ms,
        }
    }
}

/// One open MCI device.
pub(crate) struct MciDevice {
    pub alias: String,
    pub element: String,
    pub kind: MciKind,
    /// One of the `MCI_MODE_*` constants.
    pub mode: u32,
    /// Where the next command starts, in milliseconds.
    pub position_ms: u64,
}

impl Default for Winmm {
    fn default() -> Self {
        Self {
            periods: BTreeMap::new(),
            timers: BTreeMap::new(),
            next_timer_id: 0,
            joysticks: [None; JOYSTICKS],
            wave: wave::WaveState::default(),
            mmio: mmio::MmioState::default(),
            midi: Vec::new(),
            mixers: Vec::new(),
            devices: BTreeMap::new(),
            next_device: 1,
            playback: VecDeque::new(),
            left: u16::MAX,
            right: u16::MAX,
            mute: false,
            midi_messages: 0,
        }
    }
}

impl Winmm {
    /// The gain of one channel, from the mixer volume and the mute switch.
    fn gain(&self, channel: usize) -> f32 {
        if self.mute {
            return 0.0;
        }
        let code = if channel == 0 { self.left } else { self.right };
        f32::from(code) / f32::from(u16::MAX)
    }

    /// Append a rendered sound to the device queue. A sound that does not fit
    /// in the ten seconds the queue holds replaces nothing and is refused.
    pub(crate) fn enqueue(&mut self, pcm: &[f32]) -> bool {
        if self.playback.len() + pcm.len() > MAX_DEVICE_FRAMES * DEVICE_CHANNELS {
            return false;
        }
        for (index, sample) in pcm.iter().enumerate() {
            self.playback
                .push_back(sample * self.gain(index % DEVICE_CHANNELS));
        }
        true
    }

    /// Take at most `frames` stereo frames from the queue.
    pub(crate) fn drain(&mut self, frames: usize) -> Vec<f32> {
        let wanted = frames.saturating_mul(DEVICE_CHANNELS);
        let take = wanted.min(self.playback.len());
        self.playback.drain(..take).collect()
    }

    /// Drop the queued sound, as `SND_PURGE` and `mci stop` do.
    pub(crate) fn purge(&mut self) {
        self.playback.clear();
    }

    /// Whether a sound is still waiting in the queue.
    pub(crate) fn is_playing(&self) -> bool {
        !self.playback.is_empty()
    }

    /// The active notes of every open stream, ordered.
    pub(crate) fn active_notes(&self) -> Vec<ActiveNote> {
        let mut notes: Vec<ActiveNote> = self
            .midi
            .iter()
            .filter_map(Option::as_ref)
            .flat_map(|stream| stream.notes.iter().copied())
            .collect();
        notes.sort_unstable();
        notes.dedup();
        notes
    }

    /// Run `f` with the stream behind a handle, or fail with the documented
    /// invalid-handle code.
    pub(crate) fn with_midi<T>(
        &mut self,
        handle: u64,
        f: impl FnOnce(&mut MidiStream) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let index = usize::try_from(handle.wrapping_sub(1)).map_err(|_| MMSYSERR_INVALHANDLE)?;
        let stream = self
            .midi
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(MMSYSERR_INVALHANDLE)?;
        f(stream)
    }

    /// Validate a mixer object handle. The documented `MIXER_OBJECTF_HMIXER`
    /// flag marks a handle; either form names one of the open mixers.
    pub(crate) fn check_mixer(&self, handle: u64) -> Result<(), u32> {
        let index = usize::try_from(handle & 0xFFFF).map_err(|_| MMSYSERR_INVALHANDLE)?;
        match index.checked_sub(1).and_then(|slot| self.mixers.get(slot)) {
            Some(Some(())) => Ok(()),
            _ => Err(MMSYSERR_INVALHANDLE),
        }
    }

    /// Allocate a slot for a stream, returning its handle.
    pub(crate) fn add_midi(&mut self, stream: MidiStream) -> u64 {
        if let Some(index) = self.midi.iter().position(Option::is_none) {
            self.midi[index] = Some(stream);
            return index as u64 + 1;
        }
        self.midi.push(Some(stream));
        self.midi.len() as u64
    }

    /// Allocate a slot for a mixer, returning its handle.
    pub(crate) fn add_mixer(&mut self) -> u64 {
        if let Some(index) = self.mixers.iter().position(Option::is_none) {
            self.mixers[index] = Some(());
            return index as u64 + 1;
        }
        self.mixers.push(Some(()));
        self.mixers.len() as u64
    }
}

/// Read a NUL-terminated UTF-16 string from guest memory. `max` bounds the
/// characters read, and a string without a terminator inside the bound fails.
pub(crate) fn read_wide(memory: &GuestMemory, address: u64, max: usize) -> Result<String, u32> {
    if address == 0 {
        return Err(MMSYSERR_INVALPARAM);
    }
    let mut units = Vec::new();
    for index in 0..max {
        let at = address + index as u64 * 2;
        let unit = memory.read_u16(at).map_err(|_| MMSYSERR_INVALPARAM)?;
        if unit == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        units.push(unit);
    }
    Err(MMSYSERR_INVALPARAM)
}

/// Read a NUL-terminated narrow string from guest memory.
pub(crate) fn read_ascii(memory: &GuestMemory, address: u64, max: usize) -> Result<String, u32> {
    if address == 0 {
        return Err(MMSYSERR_INVALPARAM);
    }
    let mut bytes = Vec::new();
    for index in 0..max {
        let byte = memory.read_u8(address + index as u64).unwrap_or(0);
        if byte == 0 {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
    }
    Err(MMSYSERR_INVALPARAM)
}

/// Write a UTF-16 string, terminated and truncated to `chars` units, the way a
/// capability structure holds a name.
pub(crate) fn write_wide(
    memory: &mut GuestMemory,
    address: u64,
    chars: usize,
    text: &str,
) -> Result<(), MemoryError> {
    let units: Vec<u16> = text.encode_utf16().take(chars.saturating_sub(1)).collect();
    for index in 0..chars {
        let unit = units.get(index).copied().unwrap_or(0);
        memory.write_u16(address + index as u64 * 2, unit)?;
    }
    Ok(())
}

/// Write a narrow string, terminated and truncated to `chars` bytes.
pub(crate) fn write_ascii(
    memory: &mut GuestMemory,
    address: u64,
    chars: usize,
    text: &str,
) -> Result<(), MemoryError> {
    let bytes: Vec<u8> = text.bytes().take(chars.saturating_sub(1)).collect();
    for index in 0..chars {
        let byte = bytes.get(index).copied().unwrap_or(0);
        memory.write_u8(address + index as u64, byte)?;
    }
    Ok(())
}

/// Write a zeroed block, so a structure the guest receives has no residue.
pub(crate) fn clear(
    memory: &mut GuestMemory,
    address: u64,
    size: usize,
) -> Result<(), MemoryError> {
    memory.write_bytes(address, &vec![0u8; size])
}
