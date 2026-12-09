// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded GameInput v0 COM ABI over Xenora's deterministic host input model.
//! Binary constants come only from the public MIT `microsoftconnect/GameInput`
//! `include/v0/GameInput.h` and Microsoft Learn. No physical HID interception
//! is performed here: readings arrive through the host/session input flow or
//! explicit synthetic host injection.

use super::ServicesState;
use crate::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::{GuestMemory as GameMemory, MemoryError, PROCESS_HEAP};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
//! Public GameInput v0 interface and bounded gamepad readings.
//! See microsoftconnect/GameInput include/v0/GameInput.h.
use super::xinput::{XInputConnection, XInputHistoryError, XInputPublication};
use super::{ServicesState, XInputControllerState};
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const DLL: &str = "gameinput.dll";
const PRIVATE: &str = "xenora_gameinput_v0.dll";
const INVALID: u64 = 0x8007_0057;
const NOINTERFACE: u64 = 0x8000_4002;
const POINTER: u64 = 0x8000_4003;
const NOTIMPL: u64 = 0x8000_4001;
const OOM: u64 = 0x8007_000e;
const DISCONNECTED: u64 = 0x838a_0001;
const DEVICE_NOT_FOUND: u64 = 0x838a_0002;
const READING_NOT_FOUND: u64 = 0x838a_0003;
const LIMIT: ExitReason = ExitReason::IllegalInstruction(0xfe);
const KIND_KEYBOARD: u32 = 0x10;
const KIND_MOUSE: u32 = 0x20;
const KIND_GAMEPAD: u32 = 0x40000;
const KIND_CONTROLLER: u32 = 0x0e;
const STATUS_CONNECTED: u32 = 1;
const STATUS_INPUT_ENABLED: u32 = 2;
const STATUS_OUTPUT_ENABLED: u32 = 4;
const DEVICE_INFO_SIZE: usize = 0x140;
const DEVICE_EXTRA_SIZE: usize = 0x100;
const MAX_OBJECTS: usize = 512;

const IID_UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_INPUT: [u8; 16] = [
    0x7e, 0x2a, 0xbe, 0x11, 0x54, 0x42, 0x5a, 0x44, 0x9c, 0x09, 0xff, 0xc4, 0x0f, 0x00, 0x69, 0x18,
];
const IID_READING: [u8; 16] = [
    0x7a, 0x94, 0x56, 0x21, 0xfa, 0xe1, 0xe0, 0x4d, 0xa3, 0x0b, 0xd8, 0x12, 0x93, 0x1d, 0xbd, 0x8d,
];
const IID_DEVICE: [u8; 16] = [
    0xfb, 0x86, 0xdd, 0x31, 0x1b, 0x4c, 0x8a, 0x40, 0x86, 0x8f, 0x43, 0x9b, 0x3c, 0xd4, 0x71, 0x25,
];
const IID_DISPATCHER: [u8; 16] = [
    0x2e, 0xed, 0x5e, 0x41, 0xcb, 0x98, 0xc2, 0x42, 0x8f, 0x28, 0xb9, 0x46, 0x01, 0x07, 0x4e, 0x31,
];

const INPUT_METHODS: usize = 22;
const READING_METHODS: usize = 25;
const DEVICE_METHODS: usize = 22;
const DISPATCHER_METHODS: usize = 5;

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn out(memory: &mut GameMemory, address: u64, value: u64) -> Result<(), ExitReason> {
    memory.write_u64(address, value).map_err(fault)
}

fn zero(memory: &mut GameMemory, address: u64, value: u64) {
    if address != 0 && memory.check_write(address, 8).is_ok() {
        let _ = memory.write_u64(address, value);
    }
}

fn read_guid(memory: &GameMemory, address: u64) -> Result<[u8; 16], ExitReason> {
    let mut bytes = [0u8; 16];
    memory.read_bytes(address, &mut bytes).map_err(fault)?;
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ObjectKind {
    Input,
    Reading(xenora_gameinput::InputReading),
    Device(xenora_gameinput::DeviceId),
    Dispatcher,
}

#[derive(Clone)]
struct Object {
    kind: ObjectKind,
    refs: u32,
}

#[derive(Clone)]
struct ReadingCallback {
    token: u64,
    device: Option<xenora_gameinput::DeviceId>,
    kinds: u32,
    context: u64,
    entry: u64,
    next_sequence: u64,
    stopped: bool,
}

#[derive(Clone)]
struct DeviceCallback {
    token: u64,
    device: Option<xenora_gameinput::DeviceId>,
    kinds: u32,
    status_filter: u32,
    context: u64,
    entry: u64,
    stopped: bool,
    pending: VecDeque<DeviceChange>,
}

#[derive(Clone, Copy)]
struct DeviceChange {
    device: xenora_gameinput::DeviceId,
    timestamp: u64,
    current: u32,
    previous: u32,
}

struct Shared {
    input_address: u64,
    next_callback: u64,
    focus: u32,
    objects: BTreeMap<u64, Object>,
    reading_objects: BTreeMap<u64, u64>,
    device_objects: BTreeMap<xenora_gameinput::DeviceId, u64>,
    reading_callbacks: BTreeMap<u64, ReadingCallback>,
    device_callbacks: BTreeMap<u64, DeviceCallback>,
    known_devices: BTreeMap<xenora_gameinput::DeviceId, bool>,
    abi: [Vec<u64>; 4],
}

impl Shared {
    fn new() -> Self {
        Self {
            input_address: 0,
            next_callback: 1,
            focus: 0,
            objects: BTreeMap::new(),
            reading_objects: BTreeMap::new(),
            device_objects: BTreeMap::new(),
            reading_callbacks: BTreeMap::new(),
            device_callbacks: BTreeMap::new(),
            known_devices: BTreeMap::new(),
            abi: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
        }
    }
}

type SharedLock<'a> = MutexGuard<'a, Shared>;

fn lock(shared: &Arc<Mutex<Shared>>) -> SharedLock<'_> {
    shared.lock().expect("GameInput state")
}

fn input_kind(kind: xenora_gameinput::DeviceKind) -> u32 {
    match kind {
        xenora_gameinput::DeviceKind::Gamepad => KIND_GAMEPAD | KIND_CONTROLLER,
        xenora_gameinput::DeviceKind::Keyboard => KIND_KEYBOARD,
        xenora_gameinput::DeviceKind::Mouse => KIND_MOUSE,
    }
}

fn reading_kind(reading: &xenora_gameinput::InputReading) -> u32 {
    match reading.state {
        xenora_gameinput::InputState::Gamepad(_) => KIND_GAMEPAD | KIND_CONTROLLER,
        xenora_gameinput::InputState::Keyboard(_) => KIND_KEYBOARD,
        xenora_gameinput::InputState::Mouse(_) => KIND_MOUSE,
    }
}

fn object_kind(shared: &Arc<Mutex<Shared>>, address: u64) -> Option<ObjectKind> {
    lock(shared)
        .objects
        .get(&address)
        .map(|object| object.kind.clone())
}

fn is_device(shared: &Arc<Mutex<Shared>>, address: u64) -> Option<xenora_gameinput::DeviceId> {
    match object_kind(shared, address)? {
        ObjectKind::Device(device) => Some(device),
        _ => None,
    }
}

fn allocate_object(
    shared: &Arc<Mutex<Shared>>,
    memory: &mut GameMemory,
    abi_slot: usize,
    kind: ObjectKind,
    extra: usize,
) -> Result<u64, ExitReason> {
    let entries = {
        let shared = lock(shared);
        if shared.objects.len() >= MAX_OBJECTS || shared.abi[abi_slot].is_empty() {
            return Err(LIMIT);
        }
        shared.abi[abi_slot].clone()
    };
    let size = 8 + entries.len() * 8 + extra;
    let address = memory
        .map_heap_allocation(PROCESS_HEAP, size)
        .map_err(|_| LIMIT)?;
    let mut bytes = Vec::with_capacity(size);
    bytes.extend_from_slice(&(address + 8).to_le_bytes());
    for entry in &entries {
        bytes.extend_from_slice(&entry.to_le_bytes());
    }
    bytes.resize(size, 0);
    if let Err(error) = memory.write_bytes(address, &bytes) {
        memory.release_heap_allocation(PROCESS_HEAP, address);
        return Err(fault(error));
    }
    let mut shared = lock(shared);
    shared.objects.insert(address, Object { kind, refs: 1 });
    Ok(address)
}

fn release_object(
    shared: &Arc<Mutex<Shared>>,
    memory: &mut GameMemory,
    address: u64,
) -> Result<u64, ExitReason> {
    let object = {
        let mut shared = lock(shared);
        let Some(object) = shared.objects.get_mut(&address) else {
            return Ok(0);
        };
        object.refs = object.refs.saturating_sub(1);
        if object.refs != 0 {
            return Ok(u64::from(object.refs));
        }
        shared.objects.remove(&address).expect("live object")
    };
    {
        let mut shared = lock(shared);
        match &object.kind {
            ObjectKind::Reading(reading) => {
                shared.reading_objects.remove(&reading.sequence.0);
const READING: [u8; 16] = [
    0x7a, 0x94, 0x56, 0x21, 0xfa, 0xe1, 0xe0, 0x4d, 0xa3, 0x0b, 0xd8, 0x12, 0x93, 0x1d, 0xbd, 0x8d,
];
const DEVICE: [u8; 16] = [
    0xfb, 0x86, 0xdd, 0x31, 0x1b, 0x4c, 0x8a, 0x40, 0x86, 0x8f, 0x43, 0x9b, 0x3c, 0xd4, 0x71, 0x25,
];
const DEVICE_CONNECTED: u64 = 0x01;
const DEVICE_INPUT_ENABLED: u64 = 0x02;
const GAMEPAD: u32 = 0x0004_0000;
const GAMEPAD_STATE_BYTES: usize = 28;
const MAX_LIVE_READINGS: usize = 128;
const MAX_LIVE_DEVICES: usize = 128;
const INVALID: u64 = 0x80070057;
const POINTER: u64 = 0x80004003;
const NOINTERFACE: u64 = 0x80004002;
const NOTIMPL: u64 = 0x80004001;
const OOM: u64 = 0x8007000e;
const DISCONNECTED: u64 = 0x838a0001;
const DEVICE_NOT_FOUND: u64 = 0x838a0002;
const READING_NOT_FOUND: u64 = 0x838a0003;
const REFERENCE_TOO_OLD: u64 = 0x838a0004;
const LIMIT: ExitReason = ExitReason::IllegalInstruction(0xfe);
const NAMES: [&str; 22] = [
    "InputQueryInterface",
    "InputAddRef",
    "InputRelease",
    "InputGetCurrentTimestamp",
    "InputGetCurrentReading",
    "InputGetNextReading",
    "InputGetPreviousReading",
    "InputGetTemporalReading",
    "InputRegisterReadingCallback",
    "InputRegisterDeviceCallback",
    "InputRegisterGuideButtonCallback",
    "InputRegisterKeyboardLayoutCallback",
    "InputStopCallback",
    "InputUnregisterCallback",
    "InputCreateDispatcher",
    "InputCreateAggregateDevice",
    "InputFindDeviceFromId",
    "InputFindDeviceFromObject",
    "InputFindDeviceFromPlatformHandle",
    "InputFindDeviceFromPlatformString",
    "InputEnableOemDeviceSupport",
    "InputSetFocusPolicy",
];
const OBJECT_SIZE: usize = 8 + 8 * NAMES.len();
const READING_NAMES: [&str; 25] = [
    "ReadingQueryInterface",
    "ReadingAddRef",
    "ReadingRelease",
    "ReadingGetInputKind",
    "ReadingGetSequenceNumber",
    "ReadingGetTimestamp",
    "ReadingGetDevice",
    "ReadingGetRawReport",
    "ReadingGetControllerAxisCount",
    "ReadingGetControllerAxisState",
    "ReadingGetControllerButtonCount",
    "ReadingGetControllerButtonState",
    "ReadingGetControllerSwitchCount",
    "ReadingGetControllerSwitchState",
    "ReadingGetKeyCount",
    "ReadingGetKeyState",
    "ReadingGetMouseState",
    "ReadingGetTouchCount",
    "ReadingGetTouchState",
    "ReadingGetMotionState",
    "ReadingGetArcadeStickState",
    "ReadingGetFlightStickState",
    "ReadingGetGamepadState",
    "ReadingGetRacingWheelState",
    "ReadingGetUiNavigationState",
];
const READING_SIZE: usize = 8 + 8 * READING_NAMES.len();
const DEVICE_NAMES: [&str; 22] = [
    "DeviceQueryInterface",
    "DeviceAddRef",
    "DeviceRelease",
    "DeviceGetDeviceInfo",
    "DeviceGetDeviceStatus",
    "DeviceGetBatteryState",
    "DeviceCreateForceFeedbackEffect",
    "DeviceIsForceFeedbackMotorPoweredOn",
    "DeviceSetForceFeedbackMotorGain",
    "DeviceSetHapticMotorState",
    "DeviceSetRumbleState",
    "DeviceSetInputSynchronizationState",
    "DeviceSendInputSynchronizationHint",
    "DevicePowerOff",
    "DeviceCreateRawDeviceReport",
    "DeviceGetRawDeviceFeature",
    "DeviceSetRawDeviceFeature",
    "DeviceSendRawDeviceOutput",
    "DeviceSendRawDeviceOutputWithResponse",
    "DeviceExecuteRawDeviceIoControl",
    "DeviceAcquireExclusiveRawDeviceAccess",
    "DeviceReleaseExclusiveRawDeviceAccess",
];
const DEVICE_SIZE: usize = 8 + 8 * DEVICE_NAMES.len();

#[derive(Clone, Copy)]
struct Vtables {
    reading: [u64; READING_NAMES.len()],
    device: [u64; DEVICE_NAMES.len()],
}

struct Device {
    connection: XInputConnection,
    refs: u32,
    // A guest cannot use Release to consume the reading's internal reference.
    guest_refs: u32,
}

struct Reading {
    refs: u32,
    publication: XInputPublication,
    device: u64,
}

#[derive(Default)]
struct InputState {
    address: u64,
    refs: u32,
    next: u64,
    callbacks: BTreeMap<u64, bool>,
    focus: u32,
    readings: BTreeMap<u64, Reading>,
    devices: BTreeMap<u64, Device>,
}
fn fault(e: crate::memory::MemoryError) -> ExitReason {
    ExitReason::MemoryFault(e)
}
fn overlaps(p: u64, size: usize, object: u64, object_size: usize) -> bool {
    object != 0
        && p < object.saturating_add(object_size as u64)
        && p.saturating_add(size as u64) > object
}

impl InputState {
    fn validate_output(&self, m: &GuestMemory, p: u64, size: usize) -> Result<(), ExitReason> {
        if p == 0
            || overlaps(p, size, self.address, OBJECT_SIZE)
            || self
                .readings
                .keys()
                .any(|&address| overlaps(p, size, address, READING_SIZE))
            || self
                .devices
                .keys()
                .any(|&address| overlaps(p, size, address, DEVICE_SIZE))
        {
            return Err(LIMIT);
        }
        m.validate_access(p, size, "write").map_err(fault)
    }

    fn clear_output(&self, m: &mut GuestMemory, p: u64) -> Result<(), ExitReason> {
        self.validate_output(m, p, 8)?;
        m.write_u64(p, 0).map_err(fault)
    }

    fn retain_reading_device(
        &mut self,
        m: &mut GuestMemory,
        connection: XInputConnection,
        entries: &[u64; DEVICE_NAMES.len()],
    ) -> Result<Option<u64>, ExitReason> {
        if let Some((&address, device)) = self
            .devices
            .iter_mut()
            .find(|(_, device)| device.connection == connection)
        {
            device.refs = device.refs.checked_add(1).ok_or(LIMIT)?;
            return Ok(Some(address));
        }
        if self.devices.len() >= MAX_LIVE_DEVICES {
            return Ok(None);
        }
        let Some(address) = allocate_object(m, entries)? else {
            return Ok(None);
        };
        self.devices.insert(
            address,
            Device {
                connection,
                refs: 1,
                guest_refs: 0,
            },
        );
        Ok(Some(address))
    }

    fn release_device(
        &mut self,
        m: &mut GuestMemory,
        address: u64,
        guest: bool,
    ) -> Result<u64, ExitReason> {
        let device = self.devices.get_mut(&address).ok_or(LIMIT)?;
        if guest {
            device.guest_refs = device.guest_refs.checked_sub(1).ok_or(LIMIT)?;
        }
        device.refs -= 1;
        let refs = device.refs;
        if refs == 0 {
            self.devices.remove(&address);
            m.release_heap_allocation(PROCESS_HEAP, address);
        }
        Ok(u64::from(refs))
    }
}

fn live(s: &InputState, p: u64) -> Result<(), ExitReason> {
    if p == 0 || p != s.address || s.refs == 0 {
        Err(LIMIT)
    } else {
        Ok(())
    }
}
fn reference(s: &mut InputState) -> Result<u64, ExitReason> {
    s.refs = s.refs.checked_add(1).ok_or(LIMIT)?;
    Ok(u64::from(s.refs))
}

fn allocate_object<const SLOTS: usize>(
    m: &mut GuestMemory,
    entries: &[u64; SLOTS],
) -> Result<Option<u64>, ExitReason> {
    let size = 8 + 8 * SLOTS;
    let Ok(address) = m.map_heap_allocation(PROCESS_HEAP, size) else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity(size);
    bytes.extend_from_slice(&(address + 8).to_le_bytes());
    for entry in entries {
        bytes.extend_from_slice(&entry.to_le_bytes());
    }
    if let Err(error) = m.write_bytes(address, &bytes) {
        m.release_heap_allocation(PROCESS_HEAP, address);
        return Err(fault(error));
    }
    Ok(Some(address))
}

fn return_device(
    s: &mut InputState,
    m: &mut GuestMemory,
    address: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    s.validate_output(m, output, 8)?;
    let device = s.devices.get_mut(&address).ok_or(LIMIT)?;
    let refs = device.refs.checked_add(1).ok_or(LIMIT)?;
    m.write_u64(output, address).map_err(fault)?;
    device.refs = refs;
    device.guest_refs += 1;
    Ok(0)
}

fn register_devices(
    registry: &mut ImportRegistry,
    shared: &Arc<Mutex<InputState>>,
    host: &Arc<ServicesState>,
) -> [u64; DEVICE_NAMES.len()] {
    for (slot, name) in DEVICE_NAMES.iter().enumerate() {
        let shared = Arc::clone(shared);
        let host = Arc::clone(host);
        let status = match slot {
            0..=2 | 4 => ServiceStatus::Implemented,
            _ => ServiceStatus::Stub,
        };
        registry.register_with_status(PRIVATE, name, status, move |a, _, m| {
            let mut s = shared.lock().expect("GameInput state");
            let address = a.rcx;
            let device = s.devices.get_mut(&address).ok_or(LIMIT)?;
            if device.guest_refs == 0 {
                return Err(LIMIT);
            }
            match slot {
                0 => {
                    let p = a.r8;
                    if p == 0 {
                        return Ok(POINTER);
                    }
                    s.validate_output(m, p, 8)?;
                    if a.rdx == 0 {
                        s.clear_output(m, p)?;
                        return Ok(INVALID);
                    }
                    let mut iid = [0; 16];
                    m.read_bytes(a.rdx, &mut iid).map_err(fault)?;
                    if iid != DEVICE && iid != UNKNOWN {
                        s.clear_output(m, p)?;
                        return Ok(NOINTERFACE);
                    }
                    return_device(&mut s, m, address, p)
                }
                1 => {
                    device.refs = device.refs.checked_add(1).ok_or(LIMIT)?;
                    device.guest_refs += 1;
                    Ok(u64::from(device.refs))
                }
                2 => s.release_device(m, address, true),
                4 => Ok(
                    if host.xinput_publication(Some(device.connection)).is_some() {
                        DEVICE_CONNECTED | DEVICE_INPUT_ENABLED
                    } else {
                        0
                    },
                ),
                _ => Err(LIMIT),
            }
        });
    }
    DEVICE_NAMES.map(|name| {
        registry.dynamic_trampolines().expose(
            registry
                .service_index(PRIVATE, name)
                .expect("GameInput device slot"),
        )
    })
}

fn gamepad_bytes(state: XInputControllerState) -> [u8; GAMEPAD_STATE_BYTES] {
    // The public v0 button enum orders Menu/View and A/B/X/Y before the D-pad.
    // XInput orders the D-pad first and has a Guide bit without a v0 counterpart.
    let xinput = u32::from(state.buttons);
    let buttons = ((xinput & 0x0030) >> 4)
        | ((xinput & 0xf000) >> 10)
        | ((xinput & 0x000f) << 6)
        | ((xinput & 0x0300) << 2)
        | ((xinput & 0x00c0) << 6);
    let axis = |value: i16| f32::from(value) / if value < 0 { 32768.0 } else { 32767.0 };
    let values = [
        f32::from(state.left_trigger) / 255.0,
        f32::from(state.right_trigger) / 255.0,
        axis(state.left_x),
        axis(state.left_y),
        axis(state.right_x),
        axis(state.right_y),
    ];
    let mut bytes = [0; GAMEPAD_STATE_BYTES];
    bytes[..4].copy_from_slice(&buttons.to_le_bytes());
    for (out, value) in bytes[4..].chunks_exact_mut(4).zip(values) {
        out.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn register_readings(
    registry: &mut ImportRegistry,
    shared: &Arc<Mutex<InputState>>,
) -> [u64; READING_NAMES.len()] {
    for (slot, name) in READING_NAMES.iter().enumerate() {
        let shared = Arc::clone(shared);
        // Return a guest execution error for unsupported methods with no
        // HRESULT failure channel instead of reporting invented data.
        let status = match slot {
            0..=3 | 5 | 6 | 22 => ServiceStatus::Implemented,
            _ => ServiceStatus::Stub,
        };
        registry.register_with_status(PRIVATE, name, status, move |a, _, m| {
            let mut s = shared.lock().expect("GameInput state");
            let address = a.rcx;
            if !s.readings.contains_key(&address) {
                return Err(LIMIT);
            }
            match slot {
                0 => {
                    let p = a.r8;
                    if p == 0 {
                        return Ok(POINTER);
                    }
                    s.validate_output(m, p, 8)?;
                    if a.rdx == 0 {
                        m.write_u64(p, 0).map_err(fault)?;
                        return Ok(INVALID);
                    }
                    let mut iid = [0; 16];
                    m.read_bytes(a.rdx, &mut iid).map_err(fault)?;
                    if iid != READING && iid != UNKNOWN {
                        m.write_u64(p, 0).map_err(fault)?;
                        return Ok(NOINTERFACE);
                    }
                    let reading = s.readings.get_mut(&address).ok_or(LIMIT)?;
                    let refs = reading.refs.checked_add(1).ok_or(LIMIT)?;
                    m.write_u64(p, address).map_err(fault)?;
                    reading.refs = refs;
                    Ok(0)
                }
                1 => {
                    let reading = s.readings.get_mut(&address).ok_or(LIMIT)?;
                    reading.refs = reading.refs.checked_add(1).ok_or(LIMIT)?;
                    Ok(u64::from(reading.refs))
                }
                2 => {
                    let reading = s.readings.get_mut(&address).ok_or(LIMIT)?;
                    reading.refs -= 1;
                    let refs = reading.refs;
                    if refs == 0 {
                        let device = reading.device;
                        s.readings.remove(&address);
                        m.release_heap_allocation(PROCESS_HEAP, address);
                        s.release_device(m, device, false)?;
                    }
                    Ok(u64::from(refs))
                }
                3 => Ok(u64::from(GAMEPAD)),
                5 => Ok(s.readings[&address].publication.timestamp),
                6 => {
                    let device = s.readings[&address].device;
                    return_device(&mut s, m, device, a.rdx)
                }
                22 => {
                    if a.rdx == 0 {
                        return Ok(0);
                    }
                    s.validate_output(m, a.rdx, GAMEPAD_STATE_BYTES)?;
                    let reading = &s.readings[&address];
                    m.write_bytes(a.rdx, &gamepad_bytes(reading.publication.gamepad))
                        .map_err(fault)?;
                    Ok(1)
                }
                _ => Err(LIMIT),
            }
        });
    }
    READING_NAMES.map(|name| {
        registry.dynamic_trampolines().expose(
            registry
                .service_index(PRIVATE, name)
                .expect("GameInput reading slot"),
        )
    })
}

fn current_reading(
    s: &mut InputState,
    host: &ServicesState,
    m: &mut GuestMemory,
    p: u64,
    filter: u32,
    device: u64,
    entries: &Vtables,
) -> Result<u64, ExitReason> {
    if p == 0 {
        return Ok(POINTER);
    }
    s.clear_output(m, p)?;
    let Ok(connection) = device_filter(s, device) else {
        return Ok(DISCONNECTED);
    };
    let publication = host.xinput_publication(connection);
    if connection.is_some() && publication.is_none() {
        return Ok(DISCONNECTED);
    }
    if filter == 0 {
        return Ok(INVALID);
    }
    let Some(publication) = publication.filter(|_| filter & GAMEPAD != 0) else {
        return Ok(READING_NOT_FOUND);
    };
    publish_reading(s, m, p, publication, entries)
}

fn device_filter(s: &InputState, device: u64) -> Result<Option<XInputConnection>, ()> {
    if device == 0 {
        return Ok(None);
    }
    s.devices
        .get(&device)
        .filter(|device| device.guest_refs != 0)
        .map(|device| Some(device.connection))
        .ok_or(())
}

fn adjacent_reading(
    s: &mut InputState,
    host: &ServicesState,
    m: &mut GuestMemory,
    args: &crate::imports::Win64Args,
    next: bool,
    entries: &Vtables,
) -> Result<u64, ExitReason> {
    let output = args.get(4, m).map_err(fault)?;
    if output == 0 {
        return Ok(POINTER);
    }
    s.clear_output(m, output)?;
    let Some(reference) = s.readings.get(&args.rdx) else {
        return Ok(INVALID);
    };
    let filter = args.r8 as u32;
    if filter == 0 {
        return Ok(INVALID);
    }
    let Ok(connection) = device_filter(s, args.r9) else {
        return Ok(DISCONNECTED);
    };
    match host.xinput_adjacent_publication(reference.publication, connection, next) {
        Err(XInputHistoryError::Disconnected) => Ok(DISCONNECTED),
        Err(XInputHistoryError::ReferenceTooOld) => Ok(REFERENCE_TOO_OLD),
        Ok(Some(publication)) if filter & GAMEPAD != 0 => {
            publish_reading(s, m, output, publication, entries)
        }
        Ok(_) => Ok(READING_NOT_FOUND),
    }
}

fn publish_reading(
    s: &mut InputState,
    m: &mut GuestMemory,
    p: u64,
    publication: XInputPublication,
    entries: &Vtables,
) -> Result<u64, ExitReason> {
    if s.readings.len() >= MAX_LIVE_READINGS {
        return Ok(OOM);
    }
    let Some(device) = s.retain_reading_device(m, publication.connection, &entries.device)? else {
        return Ok(OOM);
    };
    let reading = allocate_object(m, &entries.reading).and_then(|address| {
        let Some(address) = address else {
            return Ok(None);
        };
        if let Err(error) = m.write_u64(p, address) {
            m.release_heap_allocation(PROCESS_HEAP, address);
            return Err(fault(error));
        }
        Ok(Some(address))
    });
    let address = match reading {
        Ok(Some(address)) => address,
        result => {
            s.release_device(m, device, false)?;
            return result.map(|_| OOM);
        }
    };
    s.readings.insert(
        address,
        Reading {
            refs: 1,
            publication,
            device,
        },
    );
    Ok(0)
}

pub(super) fn register(registry: &mut ImportRegistry, host: &Arc<ServicesState>) {
    let shared = Arc::new(Mutex::new(InputState::default()));
    let vtables = Vtables {
        reading: register_readings(registry, &shared),
        device: register_devices(registry, &shared, host),
    };
    for (slot, name) in NAMES.iter().enumerate() {
        let shared = Arc::clone(&shared);
        let host = Arc::clone(host);
        registry.register_with_status(PRIVATE, name, ServiceStatus::Partial, move |a, _, m| {
            let mut s = shared.lock().expect("GameInput state");
            live(&s, a.rcx)?;
            let object = s.address;
            match slot {
                0 => {
                    if a.r8 == 0 {
                        return Ok(POINTER);
                    }
                    s.validate_output(m, a.r8, 8)?;
                    if a.rdx == 0 {
                        s.clear_output(m, a.r8)?;
                        return Ok(INVALID);
                    }
                    let mut iid = [0; 16];
                    m.read_bytes(a.rdx, &mut iid).map_err(fault)?;
                    if iid != INPUT && iid != UNKNOWN {
                        s.clear_output(m, a.r8)?;
                        return Ok(NOINTERFACE);
                    }
                    let refs = s.refs.checked_add(1).ok_or(LIMIT)?;
                    m.write_u64(a.r8, object).map_err(fault)?;
                    s.refs = refs;
                    Ok(0)
                }
                1 => reference(&mut s),
                2 => {
                    s.refs -= 1;
                    if s.refs == 0 {
                        s.callbacks.clear();
                        s.focus = 0;
                    }
                    Ok(u64::from(s.refs))
                }
                3 => Ok(host.clock.performance_count() / 10),
                4 => current_reading(&mut s, &host, m, a.r9, a.rdx as u32, a.r8, &vtables),
                5 | 6 => adjacent_reading(&mut s, &host, m, a, slot == 5, &vtables),
                7 => {
                    let p = a.r9;
                    if p == 0 {
                        return Ok(POINTER);
                    }
                    s.clear_output(m, p)?;
                    if a.r8 != 0 {
                        return Ok(DISCONNECTED);
                    }
                    Ok(INVALID)
                }
                8..=11 => {
                    let (callback, token) = match slot {
                        8 => (a.get(5, m).map_err(fault)?, a.get(6, m).map_err(fault)?),
                        9 => (a.get(6, m).map_err(fault)?, a.get(7, m).map_err(fault)?),
                        _ => (a.r9, a.get(4, m).map_err(fault)?),
                    };
                    if token != 0 {
                        s.clear_output(m, token)?;
                    }
                    if a.rdx != 0 {
                        return Ok(DISCONNECTED);
                    }
                    if callback == 0 || m.fetch_instruction_byte(callback).is_err() {
                        return Ok(INVALID);
                    }
                    if (slot == 8 || slot == 9) && a.r8 as u32 == 0 {
                        return Ok(INVALID);
                    }
                    if slot == 9 && a.get(4, m).map_err(fault)? as u32 > 2 {
                        return Ok(INVALID);
                    }
                    if s.callbacks.len() >= 128 {
                        return Ok(OOM);
                    }
                    let next = s.next.checked_add(1).ok_or(LIMIT)?;
                    if token != 0 {
                        m.write_u64(token, next).map_err(fault)?;
                    }
                    s.next = next;
                    s.callbacks.insert(next, false);
                    Ok(0)
                }
                12 => {
                    if let Some(stopped) = s.callbacks.get_mut(&a.rdx) {
                        *stopped = true;
                    }
                    Ok(0)
                }
                13 => Ok(u64::from(s.callbacks.remove(&a.rdx).is_some())),
                14 => {
                    if a.rdx == 0 {
                        return Ok(POINTER);
                    }
                    s.clear_output(m, a.rdx)?;
                    Ok(NOTIMPL)
                }
                15..=19 => {
                    if a.r8 == 0 {
                        return Ok(POINTER);
                    }
                    s.clear_output(m, a.r8)?;
                    Ok(if slot == 15 {
                        NOTIMPL
                    } else if a.rdx == 0 {
                        INVALID
                    } else {
                        DEVICE_NOT_FOUND
                    })
                }
                20 => Ok(NOTIMPL),
                21 => {
                    let policy = a.rdx as u32;
                    if policy & !3 != 0 {
                        return Err(LIMIT);
                    }
                    s.focus = policy;
                    Ok(0)
                }
                _ => Err(LIMIT),
            }
            ObjectKind::Device(device) => {
                shared.device_objects.remove(device);
            }
            _ => {}
        }
    }
    memory.release_heap_allocation(PROCESS_HEAP, address);
    if object.kind == ObjectKind::Input {
        lock(shared).input_address = 0;
    }
    Ok(0)
}

fn addref(shared: &Arc<Mutex<Shared>>, address: u64) -> u64 {
    let mut shared = lock(shared);
    let Some(object) = shared.objects.get_mut(&address) else {
        return 0;
    };
    object.refs = object.refs.saturating_add(1);
    u64::from(object.refs)
}

fn interface_ok(kind: ObjectKind, guid: [u8; 16]) -> bool {
    guid == IID_UNKNOWN
        || match kind {
            ObjectKind::Input => guid == IID_INPUT,
            ObjectKind::Reading(_) => guid == IID_READING,
            ObjectKind::Device(_) => guid == IID_DEVICE,
            ObjectKind::Dispatcher => guid == IID_DISPATCHER,
        }
}

fn query_interface(
    shared: &Arc<Mutex<Shared>>,
    memory: &mut GameMemory,
    object: u64,
    iid: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    if iid == 0 || output == 0 {
        return Ok(POINTER);
    }
    let guid = read_guid(memory, iid)?;
    let Some(kind) = object_kind(shared, object) else {
        zero(memory, output, 0);
        return Ok(INVALID);
    };
    if !interface_ok(kind, guid) {
        zero(memory, output, 0);
        return Ok(NOINTERFACE);
    }
    addref(shared, object);
    out(memory, output, object)?;
    Ok(0)
}

fn device_kind_mask(device: &xenora_gameinput::DeviceInfo) -> u32 {
    input_kind(device.kind)
}

fn device_status(host: &xenora_gameinput::GameInputHost, id: xenora_gameinput::DeviceId) -> u32 {
    let Some(device) = host
        .devices()
        .unwrap_or_default()
        .into_iter()
        .find(|device| device.id == id)
    else {
        return 0;
    };
    if !device.connected {
        return 0;
    }
    STATUS_CONNECTED
        | STATUS_INPUT_ENABLED
        | if device.kind == xenora_gameinput::DeviceKind::Gamepad {
            STATUS_OUTPUT_ENABLED
        } else {
            0
        }
}

fn write_device_info(
    state: &Arc<ServicesState>,
    memory: &mut GameMemory,
    address: u64,
    id: xenora_gameinput::DeviceId,
) -> Result<(), ExitReason> {
    let devices = state.gameinput_host().devices().unwrap_or_default();
    let Some(device) = devices.iter().find(|device| device.id == id).cloned() else {
        return Err(LIMIT);
    };
    let mut bytes = vec![0u8; DEVICE_INFO_SIZE + DEVICE_EXTRA_SIZE];
    let info = address;
    let extra = address + DEVICE_INFO_SIZE as u64;
    let put32 = |bytes: &mut [u8], offset: usize, value: u32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put16 = |bytes: &mut [u8], offset: usize, value: u16| {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    };
    let put64 = |bytes: &mut [u8], offset: usize, value: u64| {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    };
    put32(&mut bytes, 0, DEVICE_INFO_SIZE as u32);
    put16(&mut bytes, 4, device.vendor_id);
    put16(&mut bytes, 6, device.product_id);
    put16(&mut bytes, 8, 1);
    bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
    let usage_id: u16 = match device.kind {
        xenora_gameinput::DeviceKind::Gamepad => 5,
        xenora_gameinput::DeviceKind::Keyboard => 6,
        xenora_gameinput::DeviceKind::Mouse => 2,
    };
    bytes[14..16].copy_from_slice(&usage_id.to_le_bytes());
    bytes[16..24].copy_from_slice(&1u64.to_le_bytes());
    let mut app_id = [0u8; 32];
    app_id[..8].copy_from_slice(&id.0.to_le_bytes());
    app_id[8..16].copy_from_slice(b"XenoraGI");
    bytes[32..64].copy_from_slice(&app_id);
    bytes[64..96].copy_from_slice(&app_id);
    put32(
        &mut bytes,
        96,
        match device.kind {
            xenora_gameinput::DeviceKind::Gamepad => 1,
            xenora_gameinput::DeviceKind::Keyboard => 4,
            xenora_gameinput::DeviceKind::Mouse => 3,
        },
    );
    put32(&mut bytes, 100, 0);
    put32(&mut bytes, 104, device_kind_mask(&device));
    put32(
        &mut bytes,
        108,
        if device.kind == xenora_gameinput::DeviceKind::Gamepad {
            3
        } else {
            0
        },
    );
    // Raw reports and generic controller/sensor counts stay zero. Capability
    // specific metadata follows at the fixed pointer positions of the public struct.
    match device.kind {
        xenora_gameinput::DeviceKind::Keyboard => {
            put64(&mut bytes, 208, extra);
            put32(&mut bytes, DEVICE_INFO_SIZE, 0);
            put32(&mut bytes, DEVICE_INFO_SIZE + 4, 0x409);
            put32(&mut bytes, DEVICE_INFO_SIZE + 8, 256);
        }
        xenora_gameinput::DeviceKind::Mouse => {
            put64(&mut bytes, 216, extra);
            put32(&mut bytes, DEVICE_INFO_SIZE, 0x1f);
            put32(&mut bytes, DEVICE_INFO_SIZE + 4, 1000);
            put32(&mut bytes, DEVICE_INFO_SIZE + 8, 800);
            bytes[DEVICE_INFO_SIZE + 12] = 1;
            bytes[DEVICE_INFO_SIZE + 13] = 1;
        }
        xenora_gameinput::DeviceKind::Gamepad => {
            put64(&mut bytes, 256, extra);
        }
    }
    let name = device.name.as_bytes();
    let name_at = extra + 0x80;
    let string_at = extra + 0x60;
    put32(&mut bytes, DEVICE_INFO_SIZE + 0x60, name.len() as u32 + 1);
    put32(&mut bytes, DEVICE_INFO_SIZE + 0x64, name.len() as u32);
    put64(&mut bytes, DEVICE_INFO_SIZE + 0x68, name_at);
    let relative = DEVICE_INFO_SIZE + 0x80;
    let end = (relative + name.len() + 1).min(bytes.len());
    let count = end - relative - 1;
    bytes[relative..relative + count].copy_from_slice(&name[..count]);
    bytes[relative + count] = 0;
    put64(&mut bytes, 296, string_at);
    memory.write_bytes(info, &bytes).map_err(fault)
}

fn create_device(
    shared: &Arc<Mutex<Shared>>,
    state: &Arc<ServicesState>,
    memory: &mut GameMemory,
    id: xenora_gameinput::DeviceId,
) -> Result<u64, ExitReason> {
    let existing = {
        let shared = lock(shared);
        shared
            .device_objects
            .get(&id)
            .copied()
            .filter(|address| shared.objects.contains_key(address))
    };
    if let Some(address) = existing {
        return Ok({
            addref(shared, address);
            address
        });
    }
    let address = allocate_object(
        shared,
        memory,
        2,
        ObjectKind::Device(id),
        DEVICE_INFO_SIZE + DEVICE_EXTRA_SIZE,
    )?;
    lock(shared).device_objects.insert(id, address);
    if let Err(error) =
        write_device_info(state, memory, address + 8 + DEVICE_METHODS as u64 * 8, id)
    {
        let _ = release_object(shared, memory, address);
        return Err(error);
    }
    Ok(address)
}

fn create_reading(
    shared: &Arc<Mutex<Shared>>,
    memory: &mut GameMemory,
    reading: xenora_gameinput::InputReading,
) -> Result<u64, ExitReason> {
    let existing = {
        let shared = lock(shared);
        shared
            .reading_objects
            .get(&reading.sequence.0)
            .copied()
            .filter(|address| shared.objects.contains_key(address))
    };
    if let Some(address) = existing {
        return Ok({
            addref(shared, address);
            address
        });
    }
    let sequence = reading.sequence.0;
    let address = allocate_object(shared, memory, 1, ObjectKind::Reading(reading), 0)?;
    lock(shared).reading_objects.insert(sequence, address);
    Ok(address)
}

fn choose_reading(
    state: &ServicesState,
    relation: u8,
    anchor: u64,
    kinds: u32,
    device: Option<xenora_gameinput::DeviceId>,
) -> Option<xenora_gameinput::InputReading> {
    use xenora_gameinput::{DeviceFilter, DeviceKind};
    let mut best = None;
    for kind in [DeviceKind::Gamepad, DeviceKind::Keyboard, DeviceKind::Mouse] {
        if input_kind(kind) & kinds == 0 {
            continue;
        }
        let filter = match device {
            Some(device) => DeviceFilter::Device(device),
            None => DeviceFilter::Kind(kind),
        };
        if device.is_some() && input_kind(kind) & kinds == 0 {
            continue;
        }
        let found = match relation {
            0 => state.gameinput.current_reading(filter),
            1 => state
                .gameinput
                .next_reading(xenora_gameinput::ReadingSequence(anchor), filter),
            2 => state
                .gameinput
                .previous_reading(xenora_gameinput::ReadingSequence(anchor), filter),
            _ => state.gameinput.temporal_reading(anchor, filter),
        }
        .ok()
        .flatten();
        if let Some(reading) = found
            && reading_kind(&reading) & kinds != 0
        {
            best = match best {
                None => Some(reading),
                Some(old) if reading.sequence.0 > old.sequence.0 => Some(reading),
                old => old,
            };
        }
    }
    best
}

fn validate_reading_object(
    shared: &Arc<Mutex<Shared>>,
    address: u64,
) -> Option<xenora_gameinput::InputReading> {
    match object_kind(shared, address)? {
        ObjectKind::Reading(reading) => Some(reading),
        _ => None,
    }
}

fn input_method(
    shared: Arc<Mutex<Shared>>,
    state: Arc<ServicesState>,
    slot: usize,
) -> impl Fn(&Win64Args, &mut crate::CpuState, &mut GameMemory) -> Result<u64, ExitReason>
+ Send
+ Sync
+ Clone {
    move |a, _cpu, memory| {
        let object = a.rcx;
        if object_kind(&shared, object) != Some(ObjectKind::Input) {
            return Ok(INVALID);
        }
        match slot {
            0 => query_interface(&shared, memory, object, a.rdx, a.r8),
            1 => Ok(addref(&shared, object)),
            2 => release_object(&shared, memory, object),
            3 => Ok(state.clock.performance_count() / 10),
            4..=7 => {
                let (anchor, kinds, device_address, output) = match slot {
                    4 => (0, a.rdx as u32, a.r8, a.r9),
                    5 | 6 => (
                        validate_reading_object(&shared, a.rdx)
                            .map(|r| r.sequence.0)
                            .unwrap_or(0),
                        a.r8 as u32,
                        a.r9,
                        memory.read_u64(a.rsp + 40).map_err(fault)?,
                    ),
                    _ => (a.rdx, u32::MAX, a.r8, a.r9),
                };
                if output == 0 {
                    return Ok(POINTER);
                }
                if slot != 4 && slot != 7 && validate_reading_object(&shared, a.rdx).is_none() {
                    zero(memory, output, 0);
                    return Ok(INVALID);
                }
                let device = if device_address == 0 {
                    None
                } else {
                    let Some(device) = is_device(&shared, device_address) else {
                        zero(memory, output, 0);
                        return Ok(INVALID);
                    };
                    if device_status(&state.gameinput, device) == 0 {
                        zero(memory, output, 0);
                        return Ok(DISCONNECTED);
                    }
                    Some(device)
                };
                let relation = match slot {
                    4 => 0,
                    5 => 1,
                    6 => 2,
                    _ => 3,
                };
                let kinds = if slot == 7 { u32::MAX } else { kinds };
                let Some(reading) = choose_reading(&state, relation, anchor, kinds, device) else {
                    zero(memory, output, 0);
                    return Ok(READING_NOT_FOUND);
                };
                let reading_object = create_reading(&shared, memory, reading)?;
                out(memory, output, reading_object)?;
                Ok(0)
            }
            8..=11 => {
                let callback_token_out = match slot {
                    8 => memory.read_u64(a.rsp + 56).map_err(fault)?,
                    9 => memory.read_u64(a.rsp + 64).map_err(fault)?,
                    _ => memory.read_u64(a.rsp + 40).map_err(fault)?,
                };
                if callback_token_out == 0 {
                    return Ok(POINTER);
                }
                zero(memory, callback_token_out, 0);
                let callback = match slot {
                    8 => memory.read_u64(a.rsp + 48).map_err(fault)?,
                    9 => memory.read_u64(a.rsp + 56).map_err(fault)?,
                    _ => a.r9,
                };
                if callback == 0 || memory.fetch_instruction_byte(callback).is_err() {
                    return Ok(INVALID);
                }
                if slot >= 10 {
                    // Guide-button and keyboard-layout evidence are not present in
                    // Xenora's host-only device model; refusing registration is an
                    // explicit boundary rather than a token that never means anything.
                    return Ok(NOTIMPL);
                }
                let callback_count = {
                    let shared = lock(&shared);
                    shared.reading_callbacks.len() + shared.device_callbacks.len()
                };
                if callback_count >= xenora_gameinput::MAX_CALLBACKS {
                    return Ok(OOM);
                }
                let token = {
                    let mut shared = lock(&shared);
                    let token = shared.next_callback;
                    shared.next_callback = shared.next_callback.checked_add(1).ok_or(LIMIT)?;
                    token
                };
                match slot {
                    8 => {
                        let device = if a.rdx == 0 {
                            None
                        } else {
                            let Some(device) = is_device(&shared, a.rdx) else {
                                return Ok(INVALID);
                            };
                            Some(device)
                        };
                        let context = memory.read_u64(a.rsp + 40).map_err(fault)?;
                        let next = state
                            .gameinput
                            .current_reading(xenora_gameinput::DeviceFilter::Any)
                            .ok()
                            .flatten()
                            .map(|r| r.sequence.0 + 1)
                            .unwrap_or(1);
                        lock(&shared).reading_callbacks.insert(
                            token,
                            ReadingCallback {
                                token,
                                device,
                                kinds: a.r8 as u32,
                                context,
                                entry: callback,
                                next_sequence: next,
                                stopped: false,
                            },
                        );
                    }
                    9 => {
                        let device = if a.rdx == 0 {
                            None
                        } else {
                            let Some(device) = is_device(&shared, a.rdx) else {
                                return Ok(INVALID);
                            };
                            Some(device)
                        };
                        let enumeration = memory.read_u64(a.rsp + 40).map_err(fault)? as u32;
                        if enumeration > 2 {
                            return Ok(INVALID);
                        }
                        let context = memory.read_u64(a.rsp + 48).map_err(fault)?;
                        let mut pending = VecDeque::new();
                        let now = (state.clock.performance_count() / 10).max(1);
                        let devices = state.gameinput.devices().unwrap_or_default();
                        {
                            let mut shared = lock(&shared);
                            for info in &devices {
                                shared.known_devices.insert(info.id, info.connected);
                            }
                        }
                        if enumeration == 2 {
                            for info in devices.iter().filter(|info| {
                                info.connected
                                    && device.is_none_or(|wanted| wanted == info.id)
                                    && device_kind_mask(info) & a.r8 as u32 != 0
                            }) {
                                let current = device_status(&state.gameinput, info.id);
                                if current & a.r9 as u32 != 0 {
                                    pending.push_back(DeviceChange {
                                        device: info.id,
                                        timestamp: now,
                                        current,
                                        previous: 0,
                                    });
                                }
                            }
                        }
                        lock(&shared).device_callbacks.insert(
                            token,
                            DeviceCallback {
                                token,
                                device,
                                kinds: a.r8 as u32,
                                status_filter: a.r9 as u32,
                                context,
                                entry: callback,
                                stopped: false,
                                pending,
                            },
                        );
                    }
                    _ => {}
                }
                out(memory, callback_token_out, token)?;
                Ok(0)
            }
            12 => {
                if let Some(callback) = lock(&shared).reading_callbacks.get_mut(&a.rdx) {
                    callback.stopped = true;
                }
                if let Some(callback) = lock(&shared).device_callbacks.get_mut(&a.rdx) {
                    callback.stopped = true;
                }
                Ok(0)
            }
            13 => {
                let mut shared = lock(&shared);
                Ok(u64::from(
                    shared.reading_callbacks.remove(&a.rdx).is_some()
                        || shared.device_callbacks.remove(&a.rdx).is_some(),
                ))
            }
            14 => {
                if a.rdx == 0 {
                    return Ok(POINTER);
                }
                let dispatcher = allocate_object(&shared, memory, 3, ObjectKind::Dispatcher, 0)?;
                out(memory, a.rdx, dispatcher)?;
                Ok(0)
            }
            15 => {
                if a.r8 == 0 {
                    return Ok(POINTER);
                }
                zero(memory, a.r8, 0);
                Ok(NOTIMPL)
            }
            16..=19 => {
                let output = match slot {
                    16..=18 => a.r8,
                    _ => a.r8,
                };
                if output == 0 {
                    return Ok(POINTER);
                }
                zero(memory, output, 0);
                if slot == 17 {
                    if let Some(device) = is_device(&shared, a.rdx) {
                        return create_device(&shared, &state, memory, device)
                            .and_then(|new| out(memory, output, new).map(|()| 0));
                    }
                    return Ok(DEVICE_NOT_FOUND);
                }
                if slot != 16 {
                    return Ok(DEVICE_NOT_FOUND);
                }
                if a.rdx == 0 {
                    return Ok(INVALID);
                }
                let mut bytes = [0u8; 32];
                memory.read_bytes(a.rdx, &mut bytes).map_err(fault)?;
                let raw = u64::from_le_bytes(bytes[..8].try_into().expect("id prefix"));
                let devices = state.gameinput.devices().unwrap_or_default();
                let Some(device) = devices
                    .iter()
                    .find(|device| {
                        device.id.0 == raw && bytes[8..16] == *b"XenoraGI" && bytes[16..] == [0; 16]
                    })
                    .cloned()
                else {
                    return Ok(DEVICE_NOT_FOUND);
                };
                if !device.connected {
                    return Ok(DISCONNECTED);
                }
                let object = create_device(&shared, &state, memory, device.id)?;
                out(memory, output, object)?;
                Ok(0)
            }
            20 => Ok(0),
            21 => {
                if a.rdx as u32 & !3 != 0 {
                    return Ok(INVALID);
                }
                lock(&shared).focus = a.rdx as u32;
                Ok(0)
            }
            _ => Err(LIMIT),
        }
    }
}

fn f32_bits(value: f32) -> [u8; 4] {
    value.to_bits().to_le_bytes()
}

fn gamepad_buttons(host: u32) -> u32 {
    let mut out = 0;
    for (host_bit, public_bit) in [
        (0, 2),
        (1, 3),
        (2, 4),
        (3, 5),
        (4, 10),
        (5, 11),
        (6, 0),
        (7, 1),
        (8, 12),
        (9, 13),
        (10, 6),
        (11, 7),
        (12, 8),
        (13, 9),
    ] {
        if host & (1 << host_bit) != 0 {
            out |= 1 << public_bit;
        }
    }
    out
}

fn axis_float(value: i16) -> f32 {
    if value < 0 {
        value as f32 / 32768.0
    } else {
        value as f32 / 32767.0
    }
}

fn write_gamepad(
    memory: &mut GameMemory,
    address: u64,
    state: xenora_gameinput::GamepadState,
) -> Result<(), ExitReason> {
    let mut bytes = [0u8; 28];
    bytes[..4].copy_from_slice(&gamepad_buttons(state.buttons).to_le_bytes());
    for (offset, value) in [
        (4, state.left_trigger as f32 / 65535.0),
        (8, state.right_trigger as f32 / 65535.0),
        (12, axis_float(state.left_thumb_x)),
        (16, axis_float(state.left_thumb_y)),
        (20, axis_float(state.right_thumb_x)),
        (24, axis_float(state.right_thumb_y)),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&f32_bits(value));
    }
    memory.write_bytes(address, &bytes).map_err(fault)
}

fn reading_method(
    shared: Arc<Mutex<Shared>>,
    state: Arc<ServicesState>,
    slot: usize,
) -> impl Fn(&Win64Args, &mut crate::CpuState, &mut GameMemory) -> Result<u64, ExitReason>
+ Send
+ Sync
+ Clone {
    move |a, _, memory| {
        let object = a.rcx;
        let Some(reading) = validate_reading_object(&shared, object) else {
            return Ok(if matches!(slot, 1 | 2) { 0 } else { INVALID });
        };
        match slot {
            0 => query_interface(&shared, memory, object, a.rdx, a.r8),
            1 => Ok(addref(&shared, object)),
            2 => release_object(&shared, memory, object),
            3 => Ok(u64::from(reading_kind(&reading))),
            4 => Ok(if (a.rdx as u32) & reading_kind(&reading) != 0 {
                reading.sequence.0
            } else {
                0
            }),
            5 => Ok(reading.timestamp_us),
            6 => {
                if a.rdx != 0 {
                    let device = create_device(&shared, &state, memory, reading.device)?;
                    out(memory, a.rdx, device)?;
                }
                Ok(0)
            }
            7 => {
                if a.rdx != 0 {
                    zero(memory, a.rdx, 0);
                }
                Ok(0)
            }
            8 | 10 | 12 | 17 => Ok(0),
            9 | 11 | 13 | 18 | 20 | 21 | 23 | 24 => Ok(0),
            14 => {
                let xenora_gameinput::InputState::Keyboard(keys) = reading.state else {
                    return Ok(0);
                };
                Ok(keys
                    .keys
                    .iter()
                    .map(|lane| u64::from(lane.count_ones()))
                    .sum())
            }
            15 => {
                let xenora_gameinput::InputState::Keyboard(keys) = reading.state else {
                    return Ok(0);
                };
                let count = a.rdx as usize;
                if count == 0 {
                    return Ok(keys
                        .keys
                        .iter()
                        .map(|lane| lane.count_ones() as u64)
                        .sum::<u64>());
                }
                if a.r8 == 0 {
                    return Ok(0);
                }
                let mut written = 0usize;
                'outer: for (lane_index, lane) in keys.keys.iter().copied().enumerate() {
                    for bit in 0..64 {
                        if lane & (1 << bit) == 0 {
                            continue;
                        }
                        if written == count {
                            break 'outer;
                        }
                        let key = (lane_index * 64 + bit) as u32;
                        let mut bytes = [0u8; 12];
                        bytes[..4].copy_from_slice(&key.to_le_bytes());
                        // No keyboard-layout translation is available in the
                        // host-only bitmap, so codePoint remains zero rather
                        // than inventing text input that never occurred.
                        bytes[8] = key as u8;
                        memory
                            .write_bytes(a.r8 + written as u64 * 12, &bytes)
                            .map_err(fault)?;
                        written += 1;
                    }
                }
                Ok(written as u64)
            }
            16 => {
                if a.rdx == 0 {
                    return Ok(0);
                }
                let xenora_gameinput::InputState::Mouse(mouse) = reading.state else {
                    return Ok(0);
                };
                let mut bytes = [0u8; 40];
                bytes[..4].copy_from_slice(&u32::from(mouse.buttons).to_le_bytes());
                for (offset, value) in [(8, mouse.x), (16, mouse.y), (24, mouse.wheel), (32, 0)] {
                    bytes[offset..offset + 8].copy_from_slice(&(value as i64).to_le_bytes());
                }
                memory.write_bytes(a.rdx, &bytes).map_err(fault)?;
                Ok(1)
            }
            19 => Ok(0),
            22 => {
                if a.rdx == 0 {
                    return Ok(0);
                }
                let xenora_gameinput::InputState::Gamepad(gamepad) = reading.state else {
                    return Ok(0);
                };
                write_gamepad(memory, a.rdx, gamepad)?;
                Ok(1)
            }
            _ => Err(LIMIT),
        }
    }
}

fn device_method(
    shared: Arc<Mutex<Shared>>,
    state: Arc<ServicesState>,
    slot: usize,
) -> impl Fn(&Win64Args, &mut crate::CpuState, &mut GameMemory) -> Result<u64, ExitReason>
+ Send
+ Sync
+ Clone {
    move |a, _, memory| {
        let object = a.rcx;
        let Some(device) = is_device(&shared, object) else {
            return Ok(if matches!(slot, 1 | 2) { 0 } else { INVALID });
        };
        match slot {
            0 => query_interface(&shared, memory, object, a.rdx, a.r8),
            1 => Ok(addref(&shared, object)),
            2 => release_object(&shared, memory, object),
            3 => Ok(object + 8 + DEVICE_METHODS as u64 * 8),
            4 => Ok(u64::from(device_status(&state.gameinput, device))),
            5 => {
                if a.rdx != 0 {
                    let mut bytes = [0u8; 20];
                    bytes[16..20].copy_from_slice(&(-1i32).to_le_bytes());
                    memory.write_bytes(a.rdx, &bytes).map_err(fault)?;
                }
                Ok(0)
            }
            6 => {
                if a.r8 != 0 {
                    zero(memory, a.r8, 0);
                }
                Ok(NOTIMPL)
            }
            7 => Ok(0),
            8 | 11 | 12 | 13 => Ok(0),
            9 => Ok(NOTIMPL),
            10 => {
                // Map public low/high-frequency floats onto the bounded XInput motors when
                // this device is one of the mirrored controller slots.
                if a.rdx != 0 {
                    let mut low = [0u8; 4];
                    let mut high = [0u8; 4];
                    memory.read_bytes(a.rdx, &mut low).map_err(fault)?;
                    memory.read_bytes(a.rdx + 4, &mut high).map_err(fault)?;
                    let low = f32::from_bits(u32::from_le_bytes(low));
                    let high = f32::from_bits(u32::from_le_bytes(high));
                    state.set_gameinput_rumble(device, low, high);
                }
                Ok(0)
            }
            14 | 15 => {
                if a.r8 != 0 {
                    zero(memory, a.r8, 0);
                }
                Ok(NOTIMPL)
            }
            16..=19 => Ok(NOTIMPL),
            20 => Ok(0),
            21 => Ok(0),
            _ => Err(LIMIT),
        }
    }
}

#[derive(Clone)]
enum PendingCallback {
    Reading {
        token: u64,
        context: u64,
        entry: u64,
        reading: xenora_gameinput::InputReading,
    },
    Device {
        token: u64,
        context: u64,
        entry: u64,
        change: DeviceChange,
    },
}

struct DispatchTask {
    shared: Arc<Mutex<Shared>>,
    state: Arc<ServicesState>,
    scratch: u64,
    pending: VecDeque<PendingCallback>,
    active: Option<PendingCallback>,
    active_object: Option<u64>,
}

fn collect_callbacks(
    shared: &Arc<Mutex<Shared>>,
    state: &Arc<ServicesState>,
) -> VecDeque<PendingCallback> {
    let mut out = VecDeque::new();
    let now = (state.clock.performance_count() / 10).max(1);
    let mut shared = lock(shared);
    for callback in shared.device_callbacks.values_mut() {
        while let Some(change) = callback.pending.pop_front() {
            if callback.stopped {
                continue;
            }
            out.push_back(PendingCallback::Device {
                token: callback.token,
                context: callback.context,
                entry: callback.entry,
                change,
            });
        }
    }
    let devices = state.gameinput.devices().unwrap_or_default();
    for device in devices.iter().cloned() {
        let connected = device.connected;
        let previous = shared
            .known_devices
            .insert(device.id, connected)
            .unwrap_or(false);
        if previous == connected {
            continue;
        }
        let current = if connected {
            device_status(&state.gameinput, device.id)
        } else {
            0
        };
        let old = if previous {
            STATUS_CONNECTED | STATUS_INPUT_ENABLED
        } else {
            0
        };
        for callback in shared.device_callbacks.values() {
            if callback.stopped
                || callback.device.is_some_and(|wanted| wanted != device.id)
                || device_kind_mask(&device) & callback.kinds == 0
                || callback.status_filter & (current | old) == 0
            {
                continue;
            }
            out.push_back(PendingCallback::Device {
                token: callback.token,
                context: callback.context,
                entry: callback.entry,
                change: DeviceChange {
                    device: device.id,
                    timestamp: now,
                    current,
                    previous: old,
                },
            });
        }
    }
    for callback in shared.reading_callbacks.values_mut() {
        if callback.stopped {
            continue;
        }
        while let Some(reading) = choose_reading(
            state,
            1,
            callback.next_sequence.saturating_sub(1),
            callback.kinds,
            callback.device,
        ) {
            callback.next_sequence = reading.sequence.0.saturating_add(1);
            out.push_back(PendingCallback::Reading {
                token: callback.token,
                context: callback.context,
                entry: callback.entry,
                reading,
            });
            if out.len() >= xenora_gameinput::MAX_EVENTS_PER_CALLBACK {
                break;
            }
        }
    }
    out
}

impl DispatchTask {
    fn next(&mut self, memory: &mut GameMemory) -> Result<CallbackStep, ExitReason> {
        if self.pending.is_empty() {
            self.pending = collect_callbacks(&self.shared, &self.state);
        }
        let Some(next) = self.pending.pop_front() else {
            // Xenora flushes the currently collected queue synchronously, so no
            // work remains at return time. The public quota is a best-effort
            // hint rather than a hard execution-time contract.
            return Ok(CallbackStep::Return(0));
        };
        let active = {
            let shared = lock(&self.shared);
            match &next {
                PendingCallback::Reading { token, .. } => shared
                    .reading_callbacks
                    .get(token)
                    .is_some_and(|callback| !callback.stopped),
                PendingCallback::Device { token, .. } => shared
                    .device_callbacks
                    .get(token)
                    .is_some_and(|callback| !callback.stopped),
            }
        };
        if !active {
            return self.next(memory);
        }
        match next.clone() {
            PendingCallback::Reading {
                token,
                context,
                entry,
                reading,
            } => {
                let object = create_reading(&self.shared, memory, reading)?;
                self.active_object = Some(object);
                self.active = Some(next);
                Ok(CallbackStep::Call {
                    entry,
                    args: [token, context, object, 0],
                })
            }
            PendingCallback::Device {
                token,
                context,
                entry,
                change,
            } => {
                let object = create_device(&self.shared, &self.state, memory, change.device)?;
                self.active_object = Some(object);
                memory
                    .write_u64(self.scratch, u64::from(change.current))
                    .map_err(fault)?;
                memory
                    .write_u64(self.scratch + 8, u64::from(change.previous))
                    .map_err(fault)?;
                self.active = Some(next);
                Ok(CallbackStep::Call {
                    entry,
                    args: [token, context, object, change.timestamp],
                })
            }
        }
    }
}

impl CallbackTask for DispatchTask {
    fn resume(
        &mut self,
        _: u64,
        _: u64,
        memory: &mut GameMemory,
    ) -> Result<CallbackStep, ExitReason> {
        // Callback objects are ephemeral for this bounded dispatcher: release the
        // reference created for the invocation after guest code returns.
        if let Some(object) = self.active_object.take() {
            release_object(&self.shared, memory, object)?;
        }
        self.active = None;
        self.next(memory)
    }
}

fn dispatcher_method(
    shared: Arc<Mutex<Shared>>,
    state: Arc<ServicesState>,
    slot: usize,
) -> impl Fn(&Win64Args, &mut crate::CpuState, &mut GameMemory) -> Result<u64, ExitReason>
+ Send
+ Sync
+ Clone {
    let _ = state;
    move |a, _, memory| {
        let object = a.rcx;
        if object_kind(&shared, object) != Some(ObjectKind::Dispatcher) {
            return Ok(INVALID);
        }
        match slot {
            0 => query_interface(&shared, memory, object, a.rdx, a.r8),
            1 => Ok(addref(&shared, object)),
            2 => release_object(&shared, memory, object),
            4 => {
                if a.rdx == 0 {
                    return Ok(POINTER);
                }
                zero(memory, a.rdx, 0);
                Ok(NOTIMPL)
            }
            _ => Err(LIMIT),
        }
    }
}

const INPUT_NAMES: [&str; INPUT_METHODS] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "GetCurrentTimestamp",
    "GetCurrentReading",
    "GetNextReading",
    "GetPreviousReading",
    "GetTemporalReading",
    "RegisterReadingCallback",
    "RegisterDeviceCallback",
    "RegisterGuideButtonCallback",
    "RegisterKeyboardLayoutCallback",
    "StopCallback",
    "UnregisterCallback",
    "CreateDispatcher",
    "CreateAggregateDevice",
    "FindDeviceFromId",
    "FindDeviceFromObject",
    "FindDeviceFromPlatformHandle",
    "FindDeviceFromPlatformString",
    "EnableOemDeviceSupport",
    "SetFocusPolicy",
];
const READING_NAMES: [&str; READING_METHODS] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "GetInputKind",
    "GetSequenceNumber",
    "GetTimestamp",
    "GetDevice",
    "GetRawReport",
    "GetControllerAxisCount",
    "GetControllerAxisState",
    "GetControllerButtonCount",
    "GetControllerButtonState",
    "GetControllerSwitchCount",
    "GetControllerSwitchState",
    "GetKeyCount",
    "GetKeyState",
    "GetMouseState",
    "GetTouchCount",
    "GetTouchState",
    "GetMotionState",
    "GetArcadeStickState",
    "GetFlightStickState",
    "GetGamepadState",
    "GetRacingWheelState",
    "GetUiNavigationState",
];
const DEVICE_NAMES: [&str; DEVICE_METHODS] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "GetDeviceInfo",
    "GetDeviceStatus",
    "GetBatteryState",
    "CreateForceFeedbackEffect",
    "IsForceFeedbackMotorPoweredOn",
    "SetForceFeedbackMotorGain",
    "SetHapticMotorState",
    "SetRumbleState",
    "SetInputSynchronizationState",
    "SendInputSynchronizationHint",
    "PowerOff",
    "CreateRawDeviceReport",
    "GetRawDeviceFeature",
    "SetRawDeviceFeature",
    "SendRawDeviceOutput",
    "SendRawDeviceOutputWithResponse",
    "ExecuteRawDeviceIoControl",
    "AcquireExclusiveRawDeviceAccess",
    "ReleaseExclusiveRawDeviceAccess",
];
const DISPATCHER_NAMES: [&str; DISPATCHER_METHODS] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "Dispatch",
    "OpenWaitHandle",
];

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let shared = Arc::new(Mutex::new(Shared::new()));
    // Method symbols intentionally carry their interface prefix because every
    // trampoline is a distinct service entry even when the method name repeats.
    let input_entries = {
        let mut entries = Vec::new();
        for (slot, name) in INPUT_NAMES.iter().enumerate() {
            let symbol: &'static str = Box::leak(format!("Input{name}").into_boxed_str());
            let handler = input_method(Arc::clone(&shared), Arc::clone(state), slot);
            registry.register_with_status(
                PRIVATE,
                symbol,
                ServiceStatus::Partial,
                move |a, c, m| handler(a, c, m),
            );
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(PRIVATE, symbol)
                        .expect("input method"),
                ),
            );
        }
        entries
    };
    let reading_entries = {
        let mut entries = Vec::new();
        for (slot, name) in READING_NAMES.iter().enumerate() {
            let symbol: &'static str = Box::leak(format!("Reading{name}").into_boxed_str());
            let handler = reading_method(Arc::clone(&shared), Arc::clone(state), slot);
            registry.register_with_status(
                PRIVATE,
                symbol,
                ServiceStatus::Partial,
                move |a, c, m| handler(a, c, m),
            );
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(PRIVATE, symbol)
                        .expect("reading method"),
                ),
            );
        }
        entries
    };
    let device_entries = {
        let mut entries = Vec::new();
        for (slot, name) in DEVICE_NAMES.iter().enumerate() {
            let symbol: &'static str = Box::leak(format!("Device{name}").into_boxed_str());
            let handler = device_method(Arc::clone(&shared), Arc::clone(state), slot);
            registry.register_with_status(
                PRIVATE,
                symbol,
                ServiceStatus::Partial,
                move |a, c, m| handler(a, c, m),
            );
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(PRIVATE, symbol)
                        .expect("device method"),
                ),
            );
        }
        entries
    };
    let dispatcher_entries = {
        let mut entries = Vec::new();
        for (slot, name) in DISPATCHER_NAMES.iter().enumerate() {
            let symbol: &'static str = Box::leak(format!("Dispatcher{name}").into_boxed_str());
            if slot == 3 {
                // Dispatch is callback-task driven so guest callbacks execute under
                // the same interpreter/DBT re-entry machinery as other services.
                let task_shared = Arc::clone(&shared);
                let task_state = Arc::clone(state);
                registry.register_callback_task_with_handler(
                    PRIVATE,
                    symbol,
                    ServiceStatus::Partial,
                    {
                        let handler =
                            dispatcher_method(Arc::clone(&shared), Arc::clone(state), slot);
                        move |a, c, m| handler(a, c, m)
                    },
                    move |_a, _teb, memory, scratch| {
                        let mut task = DispatchTask {
                            shared: Arc::clone(&task_shared),
                            state: Arc::clone(&task_state),
                            scratch,
                            pending: VecDeque::new(),
                            active: None,
                            active_object: None,
                        };
                        match task.next(memory)? {
                            CallbackStep::Call { entry, args } => Ok(CallbackStart::Call {
                                task: Box::new(task),
                                entry,
                                args,
                            }),
                            CallbackStep::Return(value) => Ok(CallbackStart::Return(value)),
                        }
                    },
                );
            } else {
                let handler = dispatcher_method(Arc::clone(&shared), Arc::clone(state), slot);
                registry.register_with_status(
                    PRIVATE,
                    symbol,
                    ServiceStatus::Partial,
                    move |a, c, m| handler(a, c, m),
                );
            }
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(PRIVATE, symbol)
                        .expect("dispatcher method"),
                ),
            );
        }
        entries
    };
    lock(&shared).abi = [
        input_entries,
        reading_entries,
        device_entries,
        dispatcher_entries,
    ];

    let create_shared = Arc::clone(&shared);
    registry.register_with_status(
        DLL,
        "GameInputCreate",
        ServiceStatus::Partial,
        move |a, _, memory| {
            if a.rcx == 0 {
                return Ok(POINTER);
            }
            let existing = lock(&create_shared).input_address;
            if existing != 0 {
                addref(&create_shared, existing);
                out(memory, a.rcx, existing)?;
                return Ok(0);
            }
            let object = allocate_object(&create_shared, memory, 0, ObjectKind::Input, 0)?;
            lock(&create_shared).input_address = object;
            out(memory, a.rcx, object)?;
            let mut s = shared.lock().expect("GameInput state");
            s.validate_output(m, a.rcx, 8)?;
            if s.address == 0 {
                let address = match m.map_heap_allocation(PROCESS_HEAP, OBJECT_SIZE) {
                    Ok(p) => p,
                    Err(_) => {
                        s.clear_output(m, a.rcx)?;
                        return Ok(OOM);
                    }
                };
                if overlaps(a.rcx, 8, address, OBJECT_SIZE) {
                    m.release_heap_allocation(PROCESS_HEAP, address);
                    return Err(LIMIT);
                }
                let mut bytes = Vec::with_capacity(OBJECT_SIZE);
                bytes.extend_from_slice(&(address + 8).to_le_bytes());
                for entry in entries {
                    bytes.extend_from_slice(&entry.to_le_bytes());
                }
                if let Err(e) = m.write_bytes(address, &bytes) {
                    m.release_heap_allocation(PROCESS_HEAP, address);
                    return Err(fault(e));
                }
                s.address = address;
            }
            let refs = s.refs.checked_add(1).ok_or(LIMIT)?;
            m.write_u64(a.rcx, s.address).map_err(fault)?;
            s.refs = refs;
            Ok(0)
        },
    );
    registry
        .try_ordinal_alias(DLL, "GameInputCreate", 1)
        .expect("GameInput ordinal 1");
}
