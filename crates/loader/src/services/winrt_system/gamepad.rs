// SPDX-License-Identifier: GPL-3.0-or-later
//! WinRT gamepads over the host-supplied XInput snapshots and cooperative events.
use super::foundation::{get_payload, out_bytes, out_object};
use super::*;
use crate::services::xinput::{self, XInputControllerState};

const CLASS: &str = "Windows.Gaming.Input.Gamepad";
const PAD_IID: &str = "bc7bb43c-0a69-3903-9e9d-a50f86a45de5";
const STATICS_IID: &str = "8bbce529-d49c-39e9-9560-e47dde96b7c8";
const SIGNATURE: &str = "rc(Windows.Gaming.Input.Gamepad;{bc7bb43c-0a69-3903-9e9d-a50f86a45de5})";
const MAX_EVENTS: usize = 256;
const MAX_HANDLERS: usize = 64;
const E_DISCONNECTED: i32 = 0x8007048fu32 as i32;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Gamepad {
    slot: u32,
    generation: u64,
}
#[derive(Clone)]
struct Event {
    pad: Gamepad,
    added: bool,
    tokens: Vec<u64>,
}
#[derive(Default)]
pub(super) struct State {
    generations: [u64; 4],
    handlers: BTreeMap<(bool, u64), u64>,
    events: VecDeque<Event>,
    overflow: bool,
    next: u64,
}
pub(super) fn host_changed(state: &ServicesState, slot: u32, added: bool) {
    let mut system = lock(state);
    let input = &mut system.gamepad;
    let Some(generation) = input.generations.get_mut(slot as usize) else {
        return;
    };
    if added {
        *generation = generation.saturating_add(1);
    }
    let tokens = input
        .handlers
        .keys()
        .filter_map(|(kind, token)| (*kind == added).then_some(*token))
        .collect::<Vec<_>>();
    if tokens.is_empty() {
        return;
    }
    if input.events.len() >= MAX_EVENTS {
        input.overflow = true;
        return;
    }
    input.events.push_back(Event {
        pad: Gamepad {
            slot,
            generation: *generation,
        },
        added,
        tokens,
    });
}
fn pad_interface() -> Interface {
    Interface {
        iid: iid(PAD_IID),
        methods: &[
            ("GamepadGetVibration", unsupported),
            ("GamepadPutVibration", unsupported),
            ("GamepadReading", reading),
        ],
    }
}
fn statics_interface() -> Interface {
    Interface {
        iid: iid(STATICS_IID),
        methods: &[
            ("GamepadAddAdded", unsupported),
            ("GamepadRemoveAdded", unsupported),
            ("GamepadAddRemoved", unsupported),
            ("GamepadRemoveRemoved", unsupported),
            ("Gamepads", unsupported),
        ],
    }
}
fn unsupported(
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    Ok(E_NOTIMPL)
}
fn pad(s: &ServicesState, m: &mut GuestMemory, value: Gamepad) -> Result<u64, i32> {
    let existing = {
        let system = lock(s);
        system.objects.values().find_map(|o| {
            o.payload
                .downcast_ref::<Gamepad>()
                .filter(|&&v| v == value)
                .map(|_| o.primary)
        })
    };
    if let Some(p) = existing {
        addref(s, p).ok_or(E_INVALIDARG)?;
        return Ok(p);
    }
    create(s, m, CLASS, &[pad_interface()], value)
}
fn buttons(xinput: u16) -> u32 {
    let mut result = 0;
    for (source, target) in [
        (4, 0),
        (5, 1),
        (12, 2),
        (13, 3),
        (14, 4),
        (15, 5),
        (0, 6),
        (1, 7),
        (2, 8),
        (3, 9),
        (8, 10),
        (9, 11),
        (6, 12),
        (7, 13),
    ] {
        if xinput & (1 << source) != 0 {
            result |= 1 << target;
        }
    }
    result
}
fn axis(value: i16) -> f64 {
    if value < 0 {
        f64::from(value) / 32768.0
    } else {
        f64::from(value) / 32767.0
    }
}
fn reading(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let data = match get_payload::<Gamepad>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let snapshots = xinput::winrt_snapshots(s);
    let current = lock(s).gamepad.generations[data.slot as usize];
    let Some((
        _,
        XInputControllerState {
            buttons: press,
            left_trigger,
            right_trigger,
            left_x,
            left_y,
            right_x,
            right_y,
        },
    )) = snapshots[data.slot as usize]
    else {
        return Ok(E_DISCONNECTED);
    };
    if data.generation != current {
        return Ok(E_DISCONNECTED);
    }
    // GamepadReading is 64 bytes, aligned to 8: timestamp, buttons, pad, six doubles.
    let mut bytes = [0u8; 64];
    let timestamp = s.clock.performance_count() / 10;
    bytes[..8].copy_from_slice(&timestamp.to_le_bytes());
    bytes[8..12].copy_from_slice(&buttons(press).to_le_bytes());
    let values = [
        f64::from(left_trigger) / 255.0,
        f64::from(right_trigger) / 255.0,
        axis(left_x),
        axis(left_y),
        axis(right_x),
        axis(right_y),
    ];
    for (chunk, value) in bytes[16..].as_chunks_mut::<8>().0.iter_mut().zip(values) {
        *chunk = value.to_le_bytes();
    }
    out_bytes(m, a.rdx, &bytes)
}
fn callback_hr(hr: i32) -> Outcome<CallbackStart> {
    Ok(CallbackStart::Return(hr as u32 as u64))
}
fn add_event(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    added: bool,
) -> Outcome<CallbackStart> {
    if lock(s).get::<()>(a.rcx).is_none() {
        return callback_hr(E_INVALIDARG);
    }
    if a.rdx == 0 || a.r8 == 0 || m.check_write(a.r8, 8).is_err() {
        return callback_hr(E_POINTER);
    }
    let add = delegate_method(m, a.rdx, 1)?;
    delegate_method(m, a.rdx, 2)?;
    delegate_method(m, a.rdx, 3)?;
    let token = {
        let mut sys = lock(s);
        let input = &mut sys.gamepad;
        if input.handlers.len() >= MAX_HANDLERS {
            return callback_hr(E_OUTOFMEMORY);
        }
        let Some(token) = input.next.checked_add(1) else {
            return callback_hr(E_OUTOFMEMORY);
        };
        input.next = token;
        input.handlers.insert((added, token), a.rdx);
        token
    };
    m.write_u64(a.r8, token).map_err(fault)?;
    Ok(callback_sequence(vec![(add, vec![a.rdx])], 0))
}
fn remove_event(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    added: bool,
) -> Outcome<CallbackStart> {
    if lock(s).get::<()>(a.rcx).is_none() {
        return callback_hr(E_INVALIDARG);
    }
    let removed = lock(s).gamepad.handlers.remove(&(added, a.rdx));
    match removed {
        Some(handler) => Ok(callback_sequence(
            vec![(delegate_method(m, handler, 2)?, vec![handler])],
            0,
        )),
        None => callback_hr(E_INVALIDARG),
    }
}
fn add_added(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    add_event(s, a, m, true)
}
fn remove_added(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    remove_event(s, a, m, true)
}
fn add_removed(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    add_event(s, a, m, false)
}
fn remove_removed(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
) -> Outcome<CallbackStart> {
    remove_event(s, a, m, false)
}
struct Deliver {
    state: Arc<ServicesState>,
    calls: VecDeque<(u64, [u64; 4])>,
    retained: Vec<u64>,
}
impl CallbackTask for Deliver {
    fn resume(&mut self, _: u64, _: u64, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        if let Some((entry, args)) = self.calls.pop_front() {
            return Ok(CallbackStep::Call { entry, args });
        }
        for p in self.retained.drain(..) {
            release(&self.state, m, p)?;
        }
        Ok(CallbackStep::Return(0))
    }
}
fn gamepads(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    if a.rdx == 0 || m.check_write(a.rdx, 8).is_err() {
        return callback_hr(E_POINTER);
    }
    m.write_u64(a.rdx, 0).map_err(fault)?;
    {
        let mut system = lock(s);
        if system.get::<()>(a.rcx).is_none() {
            return callback_hr(E_INVALIDARG);
        }
        if std::mem::take(&mut system.gamepad.overflow) {
            return callback_hr(E_BOUNDS);
        }
    }
    let snapshots = xinput::winrt_snapshots(s);
    let generations = lock(s).gamepad.generations;
    let mut values = Vec::new();
    for (slot, value) in snapshots.iter().enumerate() {
        if value.is_none() {
            continue;
        }
        match pad(
            s,
            m,
            Gamepad {
                slot: slot as u32,
                generation: generations[slot],
            },
        ) {
            Ok(p) => values.push(p),
            Err(e) => {
                for p in values {
                    release(s, m, p)?;
                }
                return callback_hr(e);
            }
        }
    }
    let result = vector_view(s, m, SIGNATURE, values);
    let hr = out_object(s, m, a.rdx, result)?;
    if hr != S_OK {
        return callback_hr(hr);
    }
    let (events, handlers) = {
        let mut sys = lock(s);
        let input = &mut sys.gamepad;
        (std::mem::take(&mut input.events), input.handlers.clone())
    };
    let mut calls = VecDeque::new();
    let mut retained = Vec::new();
    // All delegate references are retained before calling any Invoke; callbacks may remove tokens.
    let mut invokes = VecDeque::new();
    let mut releases = VecDeque::new();
    for event in events {
        let interested = event
            .tokens
            .iter()
            .filter_map(|token| handlers.get(&(event.added, *token)).copied())
            .collect::<Vec<_>>();
        if interested.is_empty() {
            continue;
        }
        let pointer = match pad(s, m, event.pad) {
            Ok(p) => p,
            Err(e) => {
                for p in retained {
                    release(s, m, p)?;
                }
                return callback_hr(e);
            }
        };
        retained.push(pointer);
        for handler in interested {
            calls.push_back((delegate_method(m, handler, 1)?, [handler, 0, 0, 0]));
            invokes.push_back((delegate_method(m, handler, 3)?, [handler, 0, pointer, 0]));
            releases.push_back((delegate_method(m, handler, 2)?, [handler, 0, 0, 0]));
        }
    }
    calls.append(&mut invokes);
    calls.append(&mut releases);
    match calls.pop_front() {
        Some((entry, args)) => Ok(CallbackStart::Call {
            task: Box::new(Deliver {
                state: Arc::clone(s),
                calls,
                retained,
            }),
            entry,
            args,
        }),
        None => {
            for p in retained {
                release(s, m, p)?;
            }
            callback_hr(S_OK)
        }
    }
}
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_methods(registry, state, &[pad_interface()]);
    // These are the five IGamepadStatics vtable slots, all cooperative callback adapters.
    for (name, start) in [
        (
            "GamepadAddAdded",
            add_added
                as fn(&Arc<ServicesState>, &Win64Args, &mut GuestMemory) -> Outcome<CallbackStart>,
        ),
        ("GamepadRemoveAdded", remove_added),
        ("GamepadAddRemoved", add_removed),
        ("GamepadRemoveRemoved", remove_removed),
        ("Gamepads", gamepads),
    ] {
        register_callback(registry, state, name, start);
    }
}
pub(super) fn factory(
    s: &ServicesState,
    m: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    (name == CLASS).then(|| create(s, m, CLASS, &[statics_interface(), factory_interface()], ()))
}
pub(super) fn activate(
    _: &ServicesState,
    _: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    (name == CLASS).then_some(Err(E_NOTIMPL))
}
