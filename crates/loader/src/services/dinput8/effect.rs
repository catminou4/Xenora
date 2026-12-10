// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic constant, ramp and sine effects mapped to the XInput rumble hook.
//! Parameter and timing units follow the public DIEFFECT, DIENVELOPE,
//! DICONSTANTFORCE, DIRAMPFORCE and DIPERIODIC contracts.
use super::*;
pub(super) const IID: u128 = 0xe7e1f7c0_88d2_11d0_9ad0_00a0c9a06e35;
pub(super) const CONSTANT: u128 = 0x13541c20_8e33_11d0_9ad0_00a0c9a06e35;
pub(super) const RAMP: u128 = 0x13541c21_8e33_11d0_9ad0_00a0c9a06e35;
pub(super) const SINE: u128 = 0x13541c23_8e33_11d0_9ad0_00a0c9a06e35;
const INCOMPLETE: u32 = 0x80040206;
const NOT_EXCLUSIVE: u32 = 0x80040205;
const MORE_DATA: u32 = 0x80040202;
pub(super) const ALL: u32 = 0x3ff;
const START: u32 = 0x20000000;
const NO_RESTART: u32 = 0x40000000;
const NO_DOWNLOAD: u32 = 0x80000000;
#[derive(Clone, Copy)]
enum Signal {
    Constant(i32),
    Ramp(i32, i32),
    Sine {
        magnitude: u32,
        offset: i32,
        phase: u32,
        period: u32,
    },
}
#[derive(Clone, Copy)]
struct Envelope {
    attack_level: u32,
    attack_time: u32,
    fade_level: u32,
    fade_time: u32,
}
#[derive(Clone)]
struct Parameters {
    duration: u32,
    sample: u32,
    gain: u32,
    trigger: u32,
    repeat: u32,
    delay: u32,
    coordinate: u32,
    axes: Vec<u32>,
    direction: Vec<i32>,
    envelope: Option<Envelope>,
    signal: Option<Signal>,
}
impl Default for Parameters {
    fn default() -> Self {
        Self {
            duration: u32::MAX,
            sample: 0,
            gain: 10000,
            trigger: u32::MAX,
            repeat: 0,
            delay: 0,
            coordinate: 0x12,
            axes: vec![],
            direction: vec![],
            envelope: None,
            signal: None,
        }
    }
}
pub(super) struct Effect {
    pub(super) device: u64,
    id: DeviceId,
    pub(super) guid: u128,
    parameters: Parameters,
    downloaded: bool,
    start: Option<u64>,
    iterations: u32,
}
pub(super) fn supported(state: &ServicesState, device: &Device) -> bool {
    let Some(id) = device.identity.id else {
        return false;
    };
    let slots = state.gameinput_xinput.lock().unwrap();
    slots
        .iter()
        .position(|slot| *slot == Some(id))
        .and_then(|index| state.xinput_vibration(index as u32))
        .is_some_and(|(_, _, _, supported)| supported)
}
fn time(state: &ServicesState) -> u64 {
    state.clock.performance_count() / 10
}
fn bytes(memory: &GuestMemory, address: u64, size: usize) -> Option<Vec<u8>> {
    let mut b = vec![0; size];
    memory.read_bytes(address, &mut b).ok()?;
    Some(b)
}
fn num(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn ptr(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn signal_bytes(signal: Signal) -> Vec<u8> {
    let values = match signal {
        Signal::Constant(value) => vec![value as u32],
        Signal::Ramp(start, end) => vec![start as u32, end as u32],
        Signal::Sine {
            magnitude,
            offset,
            phase,
            period,
        } => vec![magnitude, offset as u32, phase, period],
    };
    values.into_iter().flat_map(u32::to_le_bytes).collect()
}
fn signal_size(guid: u128) -> usize {
    match guid {
        CONSTANT => 4,
        RAMP => 8,
        SINE => 16,
        _ => 0,
    }
}
fn parse_signal(guid: u128, memory: &GuestMemory, address: u64, size: usize) -> Option<Signal> {
    if size != signal_size(guid) {
        return None;
    }
    let b = bytes(memory, address, size)?;
    let amplitude = |i| {
        let value = num(&b, i) as i32;
        (-10000..=10000).contains(&value).then_some(value)
    };
    Some(match guid {
        CONSTANT => Signal::Constant(amplitude(0)?),
        RAMP => Signal::Ramp(amplitude(0)?, amplitude(4)?),
        SINE if num(&b, 0) <= 10000 && num(&b, 8) < 36000 && num(&b, 12) != 0 => Signal::Sine {
            magnitude: num(&b, 0),
            offset: amplitude(4)?,
            phase: num(&b, 8),
            period: num(&b, 12),
        },
        _ => return None,
    })
}
impl Effect {
    pub(super) fn downloaded(&self) -> bool {
        self.downloaded
    }
    pub(super) fn playing(&self) -> bool {
        self.start.is_some()
    }
    pub(super) fn reset(&mut self) {
        self.downloaded = false;
    }
    pub(super) fn new(device: u64, id: DeviceId, guid: u128) -> Self {
        Self {
            device,
            id,
            guid,
            parameters: Parameters::default(),
            downloaded: false,
            start: None,
            iterations: 0,
        }
    }
    pub(super) fn stop(&mut self, state: &ServicesState) {
        if self.start.take().is_some() {
            state.set_gameinput_rumble(self.id, 0.0, 0.0);
        }
    }
    pub(super) fn update(&mut self, state: &ServicesState) {
        let Some(start) = self.start else { return };
        let elapsed = time(state).saturating_sub(start);
        let p = &self.parameters;
        let duration = u64::from(p.duration);
        if elapsed < u64::from(p.delay) {
            state.set_gameinput_rumble(self.id, 0., 0.);
            return;
        }
        let elapsed = elapsed - u64::from(p.delay);
        if p.duration != u32::MAX
            && self.iterations != u32::MAX
            && elapsed >= duration.saturating_mul(u64::from(self.iterations))
        {
            self.stop(state);
            return;
        }
        let phase = if p.duration == u32::MAX {
            elapsed
        } else {
            elapsed % duration.max(1)
        };
        let value = match p.signal {
            Some(Signal::Constant(value)) => f64::from(value),
            Some(Signal::Ramp(first, last)) if p.duration != u32::MAX => {
                f64::from(first)
                    + (f64::from(last) - f64::from(first)) * (phase as f64 / duration.max(1) as f64)
            }
            Some(Signal::Ramp(first, _)) => f64::from(first),
            Some(Signal::Sine {
                magnitude,
                offset,
                phase: initial,
                period,
            }) => {
                f64::from(offset)
                    + f64::from(magnitude)
                        * (std::f64::consts::TAU
                            * ((phase % u64::from(period)) as f64 / f64::from(period)
                                + f64::from(initial) / 36000.))
                            .sin()
            }
            None => 0.,
        };
        let mut amount = value.abs().min(10000.);
        if let Some(e) = p.envelope {
            if phase < u64::from(e.attack_time) {
                let weight = phase as f64 / f64::from(e.attack_time);
                amount = f64::from(e.attack_level) + (amount - f64::from(e.attack_level)) * weight;
            } else if p.duration != u32::MAX
                && duration.saturating_sub(phase) < u64::from(e.fade_time)
            {
                let weight = duration.saturating_sub(phase) as f64 / f64::from(e.fade_time);
                amount = f64::from(e.fade_level) + (amount - f64::from(e.fade_level)) * weight;
            }
        }
        let amount = (amount / 10000. * f64::from(p.gain) / 10000.) as f32;
        state.set_gameinput_rumble(self.id, amount, amount);
    }
    fn start(&mut self, state: &ServicesState, iterations: u32) {
        self.downloaded = true;
        self.start = Some(time(state));
        self.iterations = iterations;
        self.update(state);
    }
    pub(super) fn parameters(&mut self, memory: &GuestMemory, address: u64, flags: u32) -> u32 {
        let Some(b) = bytes(memory, address, 80) else {
            return INVALID;
        };
        let u = |i| num(&b, i);
        if u(0) != 80 || flags & !(ALL | START | NO_RESTART | NO_DOWNLOAD) != 0 {
            return INVALID;
        }
        let mut p = self.parameters.clone();
        if flags & 1 != 0 {
            if u(8) == 0 {
                return INVALID;
            }
            p.duration = u(8)
        }
        if flags & 2 != 0 {
            p.sample = u(12)
        }
        if flags & 4 != 0 {
            if u(16) > 10000 {
                return INVALID;
            }
            p.gain = u(16)
        }
        if flags & 8 != 0 {
            if u(20) != u32::MAX {
                return UNSUPPORTED;
            }
            p.trigger = u(20)
        }
        if flags & 16 != 0 {
            p.repeat = u(24)
        }
        if flags & 32 != 0 {
            let count = u(28);
            if !(1..=2).contains(&count) || !matches!(u(4) & 3, 1 | 2) {
                return INVALID;
            }
            let Some(data) = bytes(memory, ptr(&b, 32), count as usize * 4) else {
                return INVALID;
            };
            p.axes = (0..count as usize).map(|i| num(&data, i * 4)).collect();
            p.coordinate = (p.coordinate & !3) | (u(4) & 3);
        }
        if flags & 64 != 0 {
            if !matches!(u(4) & 0x70, 0x10 | 0x20 | 0x40) || p.axes.is_empty() {
                return INVALID;
            }
            let count = if u(4) & 0x70 == 0x20 { 1 } else { p.axes.len() };
            let Some(data) = bytes(memory, ptr(&b, 40), count * 4) else {
                return INVALID;
            };
            p.direction = (0..count).map(|i| num(&data, i * 4) as i32).collect();
            p.coordinate = (p.coordinate & !0x70) | (u(4) & 0x70);
        }
        if flags & 128 != 0 {
            p.envelope = if ptr(&b, 48) == 0 {
                None
            } else {
                let Some(e) = bytes(memory, ptr(&b, 48), 20) else {
                    return INVALID;
                };
                if num(&e, 0) != 20 || num(&e, 4) > 10000 || num(&e, 12) > 10000 {
                    return INVALID;
                }
                Some(Envelope {
                    attack_level: num(&e, 4),
                    attack_time: num(&e, 8),
                    fade_level: num(&e, 12),
                    fade_time: num(&e, 16),
                })
            };
        }
        if flags & 256 != 0 {
            let Some(signal) = parse_signal(self.guid, memory, ptr(&b, 64), u(56) as usize) else {
                return INVALID;
            };
            p.signal = Some(signal);
        }
        if flags & 512 != 0 {
            p.delay = u(72)
        }
        self.parameters = p;
        0
    }
    fn get_parameters(&self, memory: &mut GuestMemory, address: u64, flags: u32) -> u32 {
        let Some(mut b) = bytes(memory, address, 80) else {
            return INVALID;
        };
        if num(&b, 0) != 80 || flags & !ALL != 0 {
            return INVALID;
        }
        let p = &self.parameters;
        if flags & 1 != 0 {
            put(&mut b, 8, p.duration)
        }
        if flags & 2 != 0 {
            put(&mut b, 12, p.sample)
        }
        if flags & 4 != 0 {
            put(&mut b, 16, p.gain)
        }
        if flags & 8 != 0 {
            put(&mut b, 20, p.trigger)
        }
        if flags & 16 != 0 {
            put(&mut b, 24, p.repeat)
        }
        if flags & 96 != 0 {
            let available = num(&b, 28);
            put(&mut b, 4, p.coordinate);
            put(&mut b, 28, p.axes.len() as u32);
            if available < p.axes.len() as u32 {
                return if write(memory, address, &b) == 0 {
                    MORE_DATA
                } else {
                    INVALID
                };
            }
            if flags & 32 != 0 {
                let values: Vec<_> = p.axes.iter().flat_map(|v| v.to_le_bytes()).collect();
                if write(memory, ptr(&b, 32), &values) != 0 {
                    return INVALID;
                }
            }
            if flags & 64 != 0 {
                let values: Vec<_> = p.direction.iter().flat_map(|v| v.to_le_bytes()).collect();
                if write(memory, ptr(&b, 40), &values) != 0 {
                    return INVALID;
                }
            }
        }
        if flags & 128 != 0 {
            if let Some(e) = p.envelope {
                let values: Vec<_> = [20, e.attack_level, e.attack_time, e.fade_level, e.fade_time]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect();
                if write(memory, ptr(&b, 48), &values) != 0 {
                    return INVALID;
                }
            } else {
                b[48..56].fill(0);
            }
        }
        if flags & 256 != 0 {
            let Some(signal) = p.signal else {
                return INCOMPLETE;
            };
            let values = signal_bytes(signal);
            if num(&b, 56) < values.len() as u32 {
                put(&mut b, 56, values.len() as u32);
                return if write(memory, address, &b) == 0 {
                    MORE_DATA
                } else {
                    INVALID
                };
            }
            if write(memory, ptr(&b, 64), &values) != 0 {
                return INVALID;
            }
            put(&mut b, 56, values.len() as u32);
        }
        if flags & 512 != 0 {
            put(&mut b, 72, p.delay)
        }
        write(memory, address, &b)
    }
}
pub(super) fn info(guid_value: u128, wide: bool) -> Vec<u8> {
    let mut b = vec![0; 32 + if wide { 520 } else { 260 }];
    let len = b.len() as u32;
    put(&mut b, 0, len);
    b[4..20].copy_from_slice(&guid(guid_value));
    let (kind, label) = match guid_value {
        CONSTANT => (1, "Constant Force"),
        RAMP => (2, "Ramp Force"),
        _ => (3, "Sine"),
    };
    put(&mut b, 20, kind);
    put(&mut b, 24, ALL);
    put(&mut b, 28, ALL);
    name(&mut b[32..], label, wide);
    b
}
pub(super) fn dispatch(
    state: &ServicesState,
    shared: &mut Shared,
    slot: usize,
    a: &Win64Args,
    memory: &mut GuestMemory,
) -> u32 {
    let Some(Object {
        kind: Kind::Effect(effect),
        ..
    }) = shared.objects.get(&a.rcx)
    else {
        return INVALID;
    };
    let parent = effect.device;
    let exclusive=shared.objects.get(&parent).is_some_and(|obj|matches!(&obj.kind,Kind::Device(device) if device.acquired&&device.cooperative&1!=0&&device.connected(state)));
    let Some(Object {
        kind: Kind::Effect(effect),
        ..
    }) = shared.objects.get_mut(&a.rcx)
    else {
        return INVALID;
    };
    if exclusive {
        effect.update(state)
    } else {
        effect.stop(state)
    }
    match slot {
        4 => write(memory, a.rdx, &guid(effect.guid)),
        5 => effect.get_parameters(memory, a.rdx, a.r8 as u32),
        6 => {
            let flags = a.r8 as u32;
            if flags & START != 0 && !exclusive {
                return NOT_EXCLUSIVE;
            }
            let result = effect.parameters(memory, a.rdx, flags);
            if result != 0 {
                return result;
            }
            if flags & START != 0 {
                if effect.parameters.signal.is_none() {
                    return INCOMPLETE;
                }
                effect.start(state, 1);
            } else {
                effect.update(state);
            }
            0
        }
        7 => {
            if !exclusive {
                return NOT_EXCLUSIVE;
            }
            if a.rdx == 0 || a.rdx > u64::from(u32::MAX) || a.r8 != 0 {
                return INVALID;
            }
            if effect.parameters.signal.is_none() {
                return INCOMPLETE;
            }
            effect.start(state, a.rdx as u32);
            0
        }
        8 => {
            effect.stop(state);
            0
        }
        9 => write(
            memory,
            a.rdx,
            &u32::from(effect.start.is_some()).to_le_bytes(),
        ),
        10 => {
            if !exclusive {
                return NOT_EXCLUSIVE;
            }
            if effect.parameters.signal.is_none() {
                return INCOMPLETE;
            }
            effect.downloaded = true;
            0
        }
        11 => {
            effect.stop(state);
            effect.downloaded = false;
            0
        }
        _ => UNSUPPORTED,
    }
}
pub(super) const GUIDS: [u128; 3] = [CONSTANT, RAMP, SINE];
pub(super) const NAMES: &[&str] = &[
    "QueryInterface",
    "AddRef",
    "Release",
    "Initialize",
    "GetEffectGuid",
    "GetParameters",
    "SetParameters",
    "Start",
    "Stop",
    "GetEffectStatus",
    "Download",
    "Unload",
    "Escape",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{MockClock, XInputControllerState};
    #[test]
    fn ramp_envelope_and_expiration_follow_mock_clock() {
        let clock = Arc::new(MockClock::new(0));
        let state = ServicesState::new(clock.clone());
        assert!(state.set_xinput_controller_with_vibration(
            0,
            Some(XInputControllerState::default()),
            true
        ));
        let identity = identities(&state)
            .into_iter()
            .find(|d| d.kind == DeviceKind::Gamepad)
            .unwrap();
        let mut effect = Effect::new(0, identity.id.unwrap(), RAMP);
        effect.parameters.signal = Some(Signal::Ramp(0, 10000));
        effect.parameters.duration = 1000;
        effect.parameters.envelope = Some(Envelope {
            attack_level: 0,
            attack_time: 0,
            fade_level: 0,
            fade_time: 200,
        });
        effect.start(&state, 1);
        assert_eq!(state.xinput_vibration(0).unwrap().1, 0);
        clock.advance(5000); // 500 microseconds, midpoint of ramp
        effect.update(&state);
        assert_eq!(state.xinput_vibration(0).unwrap().1, 32767);
        clock.advance(4000); // 900 us, ramp 90% and fade 50%
        effect.update(&state);
        assert_eq!(state.xinput_vibration(0).unwrap().1, 29490);
        clock.advance(1000);
        effect.update(&state);
        assert_eq!(state.xinput_vibration(0).unwrap().1, 0);
        assert!(effect.start.is_none());
    }
}
