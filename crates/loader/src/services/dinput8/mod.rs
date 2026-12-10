// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded Win64 DirectInput 8 ABI over the session input snapshots.
//! Layout and method contracts: Microsoft Learn, DirectInput reference
//! (DIDATAFORMAT, DIDEVICEINSTANCE, DIDEVICEOBJECTDATA, IDirectInputDevice8).

mod effect;
use super::ServicesState;
use crate::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::runtime::ServiceContext;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use xenora_gameinput::{DeviceFilter, DeviceId, DeviceKind, InputState, ReadingSequence};

const PRIVATE: &str = "xenora_dinput8.dll";
const INVALID: u32 = 0x80070057;
const NOINTERFACE: u32 = 0x80004002;
const POINTER: u32 = 0x80004003;
const UNSUPPORTED: u32 = 0x80004001;
const OOM: u32 = 0x8007000e;
const NOT_ACQUIRED: u32 = 0x8007000c;
const ACQUIRED: u32 = 0x800700aa;
const NOT_BUFFERED: u32 = 0x80040207;
const NOT_FOUND: u32 = 0x80070002;
const DEVICE_NOT_REGISTERED: u32 = 0x80040154;
const INPUT_LOST: u32 = 0x8007001e;
const UNKNOWN: u128 = 0x00000000_0000_0000_c000_000000000046;
const INPUT_A: u128 = 0xbf798030_483a_4da2_aa99_5d64ed369700;
const INPUT_W: u128 = 0xbf798031_483a_4da2_aa99_5d64ed369700;
const DEVICE_A: u128 = 0x54d41080_dc15_4833_a41b_748f73a38179;
const DEVICE_W: u128 = 0x54d41081_dc15_4833_a41b_748f73a38179;
const SYS_MOUSE: u128 = 0x6f1d2b60_d5a0_11cf_bfc7_444553540000;
const SYS_KEYBOARD: u128 = 0x6f1d2b61_d5a0_11cf_bfc7_444553540000;
const BUTTON: u128 = 0xa36d02f0_c9f3_11cf_bfc7_444553540000;
const KEY: u128 = 0x55728220_d33c_11cf_bfc7_444553540000;
const X: u128 = 0xa36d02e0_c9f3_11cf_bfc7_444553540000;
const Y: u128 = 0xa36d02e1_c9f3_11cf_bfc7_444553540000;
const Z: u128 = 0xa36d02e2_c9f3_11cf_bfc7_444553540000;
const RX: u128 = 0xa36d02f4_c9f3_11cf_bfc7_444553540000;
const RY: u128 = 0xa36d02f5_c9f3_11cf_bfc7_444553540000;
const RZ: u128 = 0xa36d02e3_c9f3_11cf_bfc7_444553540000;
const POV: u128 = 0xa36d02f2_c9f3_11cf_bfc7_444553540000;

fn guid(value: u128) -> [u8; 16] {
    let mut bytes = value.to_be_bytes();
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
    bytes
}
fn read_name(memory: &GuestMemory, address: u64, wide: bool) -> Option<String> {
    if address == 0 {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..260u64 {
        let mut data = [0; 2];
        let step = if wide { 2 } else { 1 };
        memory
            .read_bytes(address.checked_add(i * step as u64)?, &mut data[..step])
            .ok()?;
        let unit = u16::from_le_bytes(data);
        if unit == 0 {
            return String::from_utf16(&units).ok();
        }
        if !wide && unit > 127 {
            return None;
        }
        units.push(unit);
    }
    None
}
fn read_guid(memory: &GuestMemory, address: u64) -> Option<[u8; 16]> {
    if address == 0 {
        return None;
    }
    let mut bytes = [0; 16];
    memory.read_bytes(address, &mut bytes).ok()?;
    Some(bytes)
}
fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn name(bytes: &mut [u8], text: &str, wide: bool) {
    if wide {
        for (slot, unit) in bytes
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(text.encode_utf16())
            .take(259)
        {
            slot.copy_from_slice(&unit.to_le_bytes());
        }
    } else {
        let n = text.len().min(259);
        bytes[..n].copy_from_slice(&text.as_bytes()[..n]);
    }
}
fn write(memory: &mut GuestMemory, address: u64, bytes: &[u8]) -> u32 {
    if memory.write_bytes(address, bytes).is_ok() {
        0
    } else {
        INVALID
    }
}
fn sized_write(memory: &mut GuestMemory, address: u64, mut bytes: Vec<u8>, old_size: usize) -> u32 {
    let Ok(size) = memory.read_u32(address) else {
        return INVALID;
    };
    let size = size as usize;
    if size != bytes.len() && size != old_size {
        return INVALID;
    }
    put(&mut bytes, 0, size as u32);
    write(memory, address, &bytes[..size])
}
#[derive(Clone)]
struct Identity {
    kind: DeviceKind,
    id: Option<DeviceId>,
    guid: u128,
    name: String,
    product_name: String,
    vendor: u16,
    product: u16,
}
fn identities(state: &ServicesState) -> Vec<Identity> {
    let devices = state.gameinput_host().devices().unwrap_or_default();
    let mut result = Vec::new();
    for (kind, guid, name) in [
        (DeviceKind::Keyboard, SYS_KEYBOARD, "System Keyboard"),
        (DeviceKind::Mouse, SYS_MOUSE, "System Mouse"),
    ] {
        result.push(Identity {
            kind,
            id: devices
                .iter()
                .find(|d| d.connected && d.kind == kind)
                .map(|d| d.id),
            guid,
            name: name.into(),
            product_name: name.into(),
            vendor: 0,
            product: 0,
        });
    }
    for d in devices
        .into_iter()
        .filter(|d| d.connected && d.kind == DeviceKind::Gamepad)
    {
        result.push(Identity {
            kind: d.kind,
            id: Some(d.id),
            guid: 0x786e6f72_6100_4000_8000_000000000000 | u128::from(d.id.0),
            product_name: d.name.clone(),
            name: d.name,
            vendor: d.vendor_id,
            product: d.product_id,
        });
    }
    result
}
impl Identity {
    fn product_guid(&self) -> u128 {
        if self.kind == DeviceKind::Gamepad {
            u128::from(u32::from(self.vendor) | (u32::from(self.product) << 16)) << 96
                | 0x00000000_0000_0000_0000_504944564944
        } else {
            self.guid
        }
    }
    fn device_type(&self) -> u32 {
        match self.kind {
            DeviceKind::Keyboard => 0x13,
            DeviceKind::Mouse => 0x12,
            DeviceKind::Gamepad => 0x10215,
        }
    }
    fn record(&self, wide: bool) -> Vec<u8> {
        let chars = if wide { 520 } else { 260 };
        let mut bytes = vec![0; 60 + chars * 2];
        let len = bytes.len() as u32;
        put(&mut bytes, 0, len);
        bytes[4..20].copy_from_slice(&guid(self.guid));
        let product = self.product_guid();
        bytes[20..36].copy_from_slice(&guid(product));
        put(&mut bytes, 36, self.device_type());
        name(&mut bytes[40..40 + chars], &self.name, wide);
        name(
            &mut bytes[40 + chars..40 + chars * 2],
            &self.product_name,
            wide,
        );
        let (page, usage): (u16, u16) = match self.kind {
            DeviceKind::Keyboard => (1, 6),
            DeviceKind::Mouse => (1, 2),
            DeviceKind::Gamepad => (1, 5),
        };
        bytes[56 + chars * 2..58 + chars * 2].copy_from_slice(&page.to_le_bytes());
        bytes[58 + chars * 2..60 + chars * 2].copy_from_slice(&usage.to_le_bytes());
        bytes
    }
}
#[derive(Clone, Copy)]
struct Control {
    guid: u128,
    kind: u32,
    instance: u32,
    offset: u32,
}
impl Control {
    fn width(self) -> u32 {
        if self.kind & 0xc != 0 { 1 } else { 4 }
    }
    fn id(self) -> u32 {
        self.kind | self.instance << 8
    }
    fn record(self, wide: bool) -> Vec<u8> {
        let chars = if wide { 520 } else { 260 };
        let mut bytes = vec![0; 56 + chars];
        let len = bytes.len() as u32;
        put(&mut bytes, 0, len);
        bytes[4..20].copy_from_slice(&guid(self.guid));
        put(&mut bytes, 20, self.offset);
        put(&mut bytes, 24, self.id());
        name(
            &mut bytes[32..32 + chars],
            &format!("Object {}", self.instance),
            wide,
        );
        bytes
    }
}
fn controls(kind: DeviceKind) -> Vec<Control> {
    let mut result = Vec::new();
    let axes: &[u128] = match kind {
        DeviceKind::Keyboard => &[],
        DeviceKind::Mouse => &[X, Y, Z],
        DeviceKind::Gamepad => &[X, Y, Z, RX, RY, RZ],
    };
    for (i, axis) in axes.iter().enumerate() {
        result.push(Control {
            guid: *axis,
            kind: if kind == DeviceKind::Mouse { 1 } else { 2 },
            instance: i as u32,
            offset: i as u32 * 4,
        });
    }
    if kind == DeviceKind::Gamepad {
        result.push(Control {
            guid: POV,
            kind: 16,
            instance: 0,
            offset: 32,
        });
    }
    let count = match kind {
        DeviceKind::Keyboard => 256,
        DeviceKind::Mouse => 8,
        DeviceKind::Gamepad => 16,
    };
    let offset = match kind {
        DeviceKind::Keyboard => 0,
        DeviceKind::Mouse => 12,
        DeviceKind::Gamepad => 48,
    };
    for i in 0..count {
        result.push(Control {
            guid: if kind == DeviceKind::Keyboard {
                KEY
            } else {
                BUTTON
            },
            kind: 4,
            instance: i,
            offset: offset + i,
        });
    }
    result
}
#[derive(Clone, Copy)]
struct Mapping {
    control: Control,
    offset: u32,
}
#[derive(Clone, Copy)]
struct Event {
    offset: u32,
    value: u32,
    time: u32,
    sequence: u32,
}
#[derive(Clone, Copy)]
struct AxisSettings {
    range: (i32, i32),
    deadzone: u32,
    saturation: u32,
}
impl Default for AxisSettings {
    fn default() -> Self {
        Self {
            range: (0, 65535),
            deadzone: 0,
            saturation: 10000,
        }
    }
}
struct Device {
    identity: Identity,
    size: u32,
    mappings: Vec<Mapping>,
    absent_pov: Vec<u32>,
    acquired: bool,
    lost: bool,
    cooperative: u32,
    capacity: usize,
    events: VecDeque<Event>,
    overflow: bool,
    sequence: ReadingSequence,
    values: Vec<u32>,
    raw_values: Vec<u32>,
    relative: bool,
    settings: [AxisSettings; 6],
}
impl Device {
    fn new(identity: Identity) -> Self {
        Self {
            identity,
            size: 0,
            mappings: vec![],
            absent_pov: vec![],
            acquired: false,
            lost: false,
            cooperative: 0,
            capacity: 0,
            events: VecDeque::new(),
            overflow: false,
            sequence: ReadingSequence(0),
            values: vec![],
            raw_values: vec![],
            relative: false,
            settings: [AxisSettings::default(); 6],
        }
    }
    fn filter(&self) -> DeviceFilter {
        if self.identity.kind == DeviceKind::Gamepad {
            self.identity
                .id
                .map_or(DeviceFilter::Kind(self.identity.kind), DeviceFilter::Device)
        } else {
            DeviceFilter::Kind(self.identity.kind)
        }
    }
    fn connected(&self, state: &ServicesState) -> bool {
        self.identity.kind != DeviceKind::Gamepad
            || self
                .identity
                .id
                .and_then(|id| state.gameinput_host().find_device(id).ok().flatten())
                .is_some_and(|d| d.connected)
    }
    fn value(&self, c: Control, state: Option<InputState>) -> u32 {
        let settings = self.settings[c.instance.min(5) as usize];
        match state {
            Some(InputState::Keyboard(k)) => {
                if scan_to_vk(c.instance as u8) != 0 && k.key_down(scan_to_vk(c.instance as u8)) {
                    128
                } else {
                    0
                }
            }
            Some(InputState::Mouse(m)) => {
                if c.kind == 4 {
                    if m.buttons & (1 << c.instance) != 0 {
                        128
                    } else {
                        0
                    }
                } else {
                    [m.x, m.y, m.wheel][c.instance as usize] as u32
                }
            }
            Some(InputState::Gamepad(g)) => {
                if c.kind == 4 {
                    return if c.instance < 10 && g.buttons & (1 << c.instance) != 0 {
                        128
                    } else {
                        0
                    };
                }
                if c.kind == 16 {
                    return match (g.buttons >> 10) & 15 {
                        1 => 0,
                        9 => 4500,
                        8 => 9000,
                        10 => 13500,
                        2 => 18000,
                        6 => 22500,
                        4 => 27000,
                        5 => 31500,
                        _ => u32::MAX,
                    };
                }
                let raw = [
                    i32::from(g.left_thumb_x) + 32768,
                    32767 - i32::from(g.left_thumb_y),
                    i32::from(g.right_thumb_x) + 32768,
                    i32::from(g.left_trigger),
                    i32::from(g.right_trigger),
                    32767 - i32::from(g.right_thumb_y),
                ][c.instance as usize];
                let center = 32768;
                let delta = raw - center;
                let magnitude = delta.abs() * 10000 / if delta > 0 { 32767 } else { 32768 };
                let adjusted = if magnitude <= settings.deadzone as i32 {
                    0
                } else if magnitude >= settings.saturation as i32 {
                    32768
                } else {
                    (magnitude - settings.deadzone as i32) * 32768
                        / (settings.saturation - settings.deadzone).max(1) as i32
                };
                let normalized = if settings.deadzone == 0 && settings.saturation == 10000 {
                    raw
                } else {
                    (center + delta.signum() * adjusted).clamp(0, 65535)
                };
                (i64::from(settings.range.0)
                    + (i64::from(settings.range.1) - i64::from(settings.range.0))
                        * i64::from(normalized)
                        / 65535) as u32
            }
            None => {
                if c.kind == 16 {
                    u32::MAX
                } else if c.kind == 2 && c.instance != 3 && c.instance != 4 {
                    ((i64::from(settings.range.0) + i64::from(settings.range.1)) / 2) as u32
                } else {
                    0
                }
            }
        }
    }
    fn refresh(&mut self, state: &ServicesState) {
        for _ in 0..4096 {
            let Ok(Some(reading)) = state
                .gameinput_host()
                .next_reading(self.sequence, self.filter())
            else {
                break;
            };
            self.sequence = reading.sequence;
            for i in 0..self.mappings.len() {
                let mapping = self.mappings[i];
                let raw = self.value(mapping.control, Some(reading.state));
                let relative = self.relative && mapping.control.kind & 3 != 0;
                let value = if relative {
                    if self.identity.kind == DeviceKind::Mouse && mapping.control.instance == 2 {
                        raw
                    } else {
                        (raw as i32).saturating_sub(self.raw_values[i] as i32) as u32
                    }
                } else {
                    raw
                };
                let changed = if relative {
                    value != 0
                } else {
                    value != self.values[i]
                };
                if changed && self.capacity != 0 {
                    if self.events.len() == self.capacity {
                        self.events.pop_front();
                        self.overflow = true;
                    }
                    self.events.push_back(Event {
                        offset: mapping.offset,
                        value,
                        time: (reading.timestamp_us / 1000) as u32,
                        sequence: reading.sequence.0 as u32,
                    });
                }
                if relative {
                    self.values[i] = (self.values[i] as i32).saturating_add(value as i32) as u32;
                } else {
                    self.values[i] = value;
                }
                self.raw_values[i] = raw;
            }
        }
    }
}
// DirectInput keyboard offsets are scan codes, while the host bitmap uses VKs.
fn scan_to_vk(scan: u8) -> u8 {
    match scan {
        1 => 0x1b,
        12 => 0xbd,
        13 => 0xbb,
        26 => 0xdb,
        27 => 0xdd,
        39 => 0xba,
        40 => 0xde,
        41 => 0xc0,
        43 => 0xdc,
        51 => 0xbc,
        52 => 0xbe,
        53 => 0xbf,
        58 => 0x14,
        69 => 0x90,
        70 => 0x91,
        71 => 0x67,
        72 => 0x68,
        73 => 0x69,
        74 => 0x6d,
        75 => 0x64,
        76 => 0x65,
        77 => 0x66,
        78 => 0x6b,
        79 => 0x61,
        80 => 0x62,
        81 => 0x63,
        82 => 0x60,
        83 => 0x6e,
        0x9c => 13,
        0x9d => 0xa3,
        0xb5 => 0x6f,
        0xb7 => 0x2c,
        0xb8 => 0xa5,
        0xc7 => 0x24,
        0xc9 => 0x21,
        0xcf => 0x23,
        0xd1 => 0x22,
        0xd2 => 0x2d,
        0xd3 => 0x2e,
        0xdb => 0x5b,
        0xdc => 0x5c,
        0xdd => 0x5d,
        2..=10 => b'1' + scan - 2,
        11 => b'0',
        14 => 8,
        15 => 9,
        16..=25 => b"QWERTYUIOP"[(scan - 16) as usize],
        28 => 13,
        29 => 0x11,
        30..=38 => b"ASDFGHJKL"[(scan - 30) as usize],
        42 | 54 => 0x10,
        44..=50 => b"ZXCVBNM"[(scan - 44) as usize],
        56 => 0x12,
        57 => 32,
        59..=68 => 0x70 + scan - 59,
        87 => 0x7a,
        88 => 0x7b,
        0xc8 => 0x26,
        0xcb => 0x25,
        0xcd => 0x27,
        0xd0 => 0x28,
        _ => 0,
    }
}
enum Kind {
    Input,
    Device(Device),
    Effect(effect::Effect),
}
struct Object {
    wide: bool,
    references: u32,
    kind: Kind,
}
#[derive(Clone, Default)]
struct FriendlyNames {
    instance: Option<String>,
    product: Option<String>,
}
impl FriendlyNames {
    fn apply(&self, identity: &mut Identity) {
        if let Some(name) = &self.instance {
            identity.name.clone_from(name);
        }
        if let Some(name) = &self.product {
            identity.product_name.clone_from(name);
        }
    }
}
#[derive(Default)]
pub(super) struct Shared {
    tables: [Vec<u64>; 3],
    objects: BTreeMap<u64, Object>,
    friendly_names: BTreeMap<u128, FriendlyNames>,
}
impl Shared {
    fn identities(&self, state: &ServicesState) -> Vec<Identity> {
        let mut devices = identities(state);
        for device in &mut devices {
            if let Some(names) = self.friendly_names.get(&device.guid) {
                names.apply(device);
            }
        }
        devices
    }
    fn change_name(
        &mut self,
        state: &ServicesState,
        guid: u128,
        product: bool,
        name: String,
    ) -> u32 {
        // Device IDs identify connection episodes. Keep connected devices and
        // disconnected devices while a guest still owns an object for them.
        let mut retained: Vec<_> = identities(state).into_iter().map(|d| d.guid).collect();
        retained.extend(
            self.objects
                .values()
                .filter_map(|object| match &object.kind {
                    Kind::Device(device) => Some(device.identity.guid),
                    _ => None,
                }),
        );
        self.friendly_names
            .retain(|guid, _| retained.contains(guid));
        if !self.friendly_names.contains_key(&guid) && self.friendly_names.len() >= 512 {
            return OOM;
        }
        let names = self.friendly_names.entry(guid).or_default();
        if product {
            names.product = Some(name)
        } else {
            names.instance = Some(name)
        }
        for object in self.objects.values_mut() {
            if let Kind::Device(device) = &mut object.kind
                && device.identity.guid == guid
            {
                names.apply(&mut device.identity);
            }
        }
        0
    }
}
fn friendly_property(
    state: &ServicesState,
    shared: &mut Shared,
    memory: &mut GuestMemory,
    a: &Win64Args,
    set: bool,
) -> u32 {
    let Some(Object {
        kind: Kind::Device(device),
        ..
    }) = shared.objects.get(&a.rcx)
    else {
        return INVALID;
    };
    if set && device.acquired {
        return ACQUIRED;
    }
    let mut header = [0; 16];
    if memory.read_bytes(a.r8, &mut header).is_err() {
        return INVALID;
    }
    let value = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    if value(0) != 536 || value(4) != 16 || value(8) != 0 || value(12) != 0 {
        return INVALID;
    }
    let Some(payload) = a.r8.checked_add(16) else {
        return INVALID;
    };
    let product = a.rdx == 14;
    if !set {
        let mut data = [0; 520];
        let selected = if product {
            &device.identity.product_name
        } else {
            &device.identity.name
        };
        name(&mut data, selected, true);
        return write(memory, payload, &data);
    }
    let mut data = [0; 520];
    if memory.read_bytes(payload, &mut data).is_err() {
        return INVALID;
    }
    let units: Vec<_> = data
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let Some(count) = units.iter().position(|unit| *unit == 0) else {
        return INVALID;
    };
    // The synthetic session names use printable ASCII for lossless A/W
    // round-trips, even though DIPROPSTRING itself always carries UTF-16.
    if !units[..count].iter().all(|unit| (32..=126).contains(unit)) {
        return INVALID;
    }
    let Some(label) = String::from_utf16(&units[..count]).ok() else {
        return INVALID;
    };
    shared.change_name(state, device.identity.guid, product, label)
}

fn allocate(shared: &mut Shared, memory: &mut GuestMemory, kind: Kind, wide: bool) -> Option<u64> {
    if shared.objects.len() >= 512 {
        return None;
    }
    let table = &shared.tables[match &kind {
        Kind::Input => 0,
        Kind::Device(_) => 1,
        Kind::Effect(_) => 2,
    }];
    if table.is_empty() {
        return None;
    }
    let ptr = memory
        .map_heap_allocation(PROCESS_HEAP, 8 + table.len() * 8)
        .ok()?;
    let mut bytes = (ptr + 8).to_le_bytes().to_vec();
    for slot in table {
        bytes.extend(slot.to_le_bytes());
    }
    if memory.write_bytes(ptr, &bytes).is_err() {
        memory.release_heap_allocation(PROCESS_HEAP, ptr);
        return None;
    }
    shared.objects.insert(
        ptr,
        Object {
            wide,
            references: 1,
            kind,
        },
    );
    Some(ptr)
}
pub(crate) fn direct_input8_create(
    context: &mut ServiceContext<'_>,
    _instance: u64,
    version: u32,
    iid: u64,
    output: u64,
    outer: u64,
) -> Result<u32, ExitReason> {
    let memory = &mut *context.memory;
    if output == 0 || memory.write_u64(output, 0).is_err() {
        return Ok(POINTER);
    }
    if outer != 0 {
        return Ok(0x80040110);
    }
    if version != 0x800 {
        return Ok(INVALID);
    }
    let Some(iid) = read_guid(memory, iid) else {
        return Ok(POINTER);
    };
    let wide = if iid == guid(INPUT_A) {
        false
    } else if iid == guid(INPUT_W) {
        true
    } else {
        return Ok(NOINTERFACE);
    };
    let mut shared = context.state.dinput8.lock().unwrap();
    let Some(ptr) = allocate(&mut shared, memory, Kind::Input, wide) else {
        return Ok(OOM);
    };
    memory
        .write_u64(output, ptr)
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}
fn common(
    state: &ServicesState,
    shared: &mut Shared,
    memory: &mut GuestMemory,
    a: &Win64Args,
    slot: usize,
) -> u32 {
    let Some(object) = shared.objects.get_mut(&a.rcx) else {
        return INVALID;
    };
    match slot {
        0 => {
            if a.r8 == 0 || memory.write_u64(a.r8, 0).is_err() {
                return POINTER;
            }
            if a.rdx == 0 {
                return POINTER;
            }
            let iid = match (&object.kind, object.wide) {
                (Kind::Input, false) => INPUT_A,
                (Kind::Input, true) => INPUT_W,
                (Kind::Device(_), false) => DEVICE_A,
                (Kind::Device(_), true) => DEVICE_W,
                (Kind::Effect(_), _) => effect::IID,
            };
            if !read_guid(memory, a.rdx).is_some_and(|g| g == guid(iid) || g == guid(UNKNOWN)) {
                return NOINTERFACE;
            }
            if memory.write_u64(a.r8, a.rcx).is_err() {
                return INVALID;
            }
            object.references = object.references.saturating_add(1);
            0
        }
        1 => {
            object.references = object.references.saturating_add(1);
            object.references
        }
        2 => {
            object.references -= 1;
            let refs = object.references;
            if refs == 0 {
                if let Some(Object {
                    kind: Kind::Effect(mut effect),
                    ..
                }) = shared.objects.remove(&a.rcx)
                {
                    effect.stop(state);
                    if let Some(parent) = shared.objects.get_mut(&effect.device) {
                        parent.references -= 1;
                        if parent.references == 0 {
                            shared.objects.remove(&effect.device);
                            memory.release_heap_allocation(PROCESS_HEAP, effect.device);
                        }
                    }
                }
                memory.release_heap_allocation(PROCESS_HEAP, a.rcx);
            }
            refs
        }
        _ => UNSUPPORTED,
    }
}
fn format(device: &mut Device, memory: &GuestMemory, address: u64) -> u32 {
    if device.acquired {
        return ACQUIRED;
    }
    let mut bytes = [0; 32];
    if memory.read_bytes(address, &mut bytes).is_err() {
        return INVALID;
    }
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let size = u32_at(12);
    let count = u32_at(16);
    let ptr = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
    if u32_at(0) != 32
        || u32_at(4) != 24
        || !matches!(u32_at(8), 1 | 2)
        || size == 0
        || !size.is_multiple_of(4)
        || size > 65536
        || count > 1024
    {
        return INVALID;
    }
    let mut mappings: Vec<Mapping> = vec![];
    let mut spans: Vec<(u32, u32)> = vec![];
    let mut absent_pov = vec![];
    let available = controls(device.identity.kind);
    for i in 0..count {
        let Some(entry) = ptr.checked_add(u64::from(i) * 24) else {
            return INVALID;
        };
        let mut b = [0; 24];
        if memory.read_bytes(entry, &mut b).is_err() {
            return INVALID;
        }
        let g = u64::from_le_bytes(b[..8].try_into().unwrap());
        let offset = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let t = u32::from_le_bytes(b[12..16].try_into().unwrap());
        let flags = u32::from_le_bytes(b[16..20].try_into().unwrap());
        let width = if t & 0xc != 0 { 1 } else { 4 };
        if width == 4 && !offset.is_multiple_of(4) {
            return INVALID;
        }
        let Some(end) = offset.checked_add(width) else {
            return INVALID;
        };
        if end > size
            || spans
                .iter()
                .any(|(start, stop)| offset < *stop && *start < end)
        {
            return INVALID;
        }
        spans.push((offset, end));
        let wanted = (t >> 8) & 0xffff;
        let g = if g == 0 {
            None
        } else {
            match read_guid(memory, g) {
                Some(g) => Some(g),
                None => return INVALID,
            }
        };
        let found = available.iter().copied().find(|c| {
            (flags & 0xf00 == 0 || flags & 0xf00 == 0x100)
                && c.kind & t & 0xff != 0
                && (wanted == 0xffff || wanted == c.instance)
                && g.is_none_or(|g| g == guid(c.guid))
                && !mappings.iter().any(|m| m.control.id() == c.id())
        });
        let Some(control) = found else {
            if t & 0x80000000 != 0 {
                if t & 0x10 != 0 {
                    absent_pov.push(offset);
                }
                continue;
            }
            return INVALID;
        };
        let Some(end) = offset.checked_add(control.width()) else {
            return INVALID;
        };
        if end > size
            || mappings
                .iter()
                .any(|m| offset < m.offset + m.control.width() && m.offset < end)
        {
            return INVALID;
        }
        mappings.push(Mapping { control, offset });
    }
    device.size = size;
    device.relative = u32_at(8) == 2;
    device.mappings = mappings;
    device.absent_pov = absent_pov;
    device.values = device
        .mappings
        .iter()
        .map(|m| device.value(m.control, None))
        .collect();
    device.raw_values = device.values.clone();
    0
}
fn property(device: &mut Device, memory: &mut GuestMemory, a: &Win64Args, set: bool) -> u32 {
    if set && device.acquired {
        return ACQUIRED;
    }
    let mut header = [0; 16];
    if memory.read_bytes(a.r8, &mut header).is_err() {
        return INVALID;
    }
    let u = |i| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    let (size, object, how) = (u(0), u(8), u(12));
    if u(4) != 16 || how > 2 {
        return INVALID;
    }
    let Some(payload) = a.r8.checked_add(16) else {
        return INVALID;
    };
    if matches!(a.rdx, 1 | 2 | 24) {
        if size != 20 || how != 0 || object != 0 {
            return INVALID;
        }
        if set {
            if a.rdx == 24 {
                return UNSUPPORTED;
            }
            let Ok(value) = memory.read_u32(payload) else {
                return INVALID;
            };
            if a.rdx == 2 {
                if value > 1 {
                    return INVALID;
                }
                device.relative = value == 1;
                return 0;
            }
            if value > 4096 {
                return INVALID;
            }
            device.capacity = value as usize;
            device.events.clear();
            device.overflow = false;
            return 0;
        }
        let value = if a.rdx == 1 {
            device.capacity as u32
        } else if a.rdx == 2 {
            u32::from(device.relative)
        } else {
            u32::from(device.identity.vendor) | (u32::from(device.identity.product) << 16)
        };
        return write(memory, payload, &value.to_le_bytes());
    }
    if !matches!(a.rdx, 4..=6) {
        return UNSUPPORTED;
    }
    if device.identity.kind != DeviceKind::Gamepad {
        return UNSUPPORTED;
    }
    if size != if a.rdx == 4 { 24 } else { 20 } {
        return INVALID;
    }
    let index = match how {
        0 if object == 0 => None,
        1 => match device
            .mappings
            .iter()
            .find(|m| m.offset == object && m.control.kind == 2)
        {
            Some(m) => Some(m.control.instance as usize),
            None => return NOT_FOUND,
        },
        2 => match controls(device.identity.kind)
            .into_iter()
            .find(|c| c.id() == object && c.kind == 2)
        {
            Some(c) => Some(c.instance as usize),
            None => return NOT_FOUND,
        },
        _ => return INVALID,
    };
    let old = device.settings[index.unwrap_or(0)];
    if !set {
        let mut bytes = Vec::new();
        match a.rdx {
            4 => {
                bytes.extend(old.range.0.to_le_bytes());
                bytes.extend(old.range.1.to_le_bytes());
            }
            5 => bytes.extend(old.deadzone.to_le_bytes()),
            6 => bytes.extend(old.saturation.to_le_bytes()),
            _ => unreachable!(),
        }
        return write(memory, payload, &bytes);
    }
    let Ok(value) = memory.read_u32(payload) else {
        return INVALID;
    };
    let range_max = if a.rdx == 4 {
        let Some(address) = payload.checked_add(4) else {
            return INVALID;
        };
        let Ok(max) = memory.read_u32(address) else {
            return INVALID;
        };
        if value as i32 >= max as i32 {
            return INVALID;
        }
        max
    } else {
        0
    };
    let mut settings = device.settings;
    for (i, axis) in settings
        .iter_mut()
        .enumerate()
        .filter(|(i, _)| index.is_none_or(|wanted| *i == wanted))
    {
        let _ = i;
        match a.rdx {
            4 => axis.range = (value as i32, range_max as i32),
            5 if value <= 10000 && value <= axis.saturation => axis.deadzone = value,
            6 if value <= 10000 && value >= axis.deadzone => axis.saturation = value,
            _ => return INVALID,
        }
    }
    device.settings = settings;
    0
}
fn get_data(device: &mut Device, memory: &mut GuestMemory, a: &Win64Args) -> u32 {
    if device.capacity == 0 {
        return NOT_BUFFERED;
    }
    let size = a.rdx as usize;
    if !matches!(size, 16 | 24) {
        return INVALID;
    }
    let Ok(request) = memory.read_u32(a.r9) else {
        return INVALID;
    };
    let Ok(flags) = a.get(4, memory) else {
        return INVALID;
    };
    if flags > 1 {
        return INVALID;
    }
    if request == 0 {
        let result = write(memory, a.r9, &(device.events.len() as u32).to_le_bytes());
        return if result == 0 {
            u32::from(device.overflow)
        } else {
            result
        };
    }
    let count = (request as usize).min(device.events.len());
    if a.r8 != 0 {
        let mut bytes = vec![0; count * size];
        for (i, event) in device.events.iter().take(count).enumerate() {
            let b = &mut bytes[i * size..(i + 1) * size];
            put(b, 0, event.offset);
            put(b, 4, event.value);
            put(b, 8, event.time);
            put(b, 12, event.sequence);
        }
        if write(memory, a.r8, &bytes) != 0 {
            return INVALID;
        }
    }
    if write(memory, a.r9, &(count as u32).to_le_bytes()) != 0 {
        return INVALID;
    }
    let result = u32::from(device.overflow);
    if flags == 0 {
        device.events.drain(..count);
        device.overflow = false;
    }
    result
}
fn method(
    state: &ServicesState,
    interface: usize,
    slot: usize,
    a: &Win64Args,
    memory: &mut GuestMemory,
) -> u32 {
    let mut shared = state.dinput8.lock().unwrap();
    if slot < 3 {
        return common(state, &mut shared, memory, a, slot);
    }
    if interface == 2 {
        return effect::dispatch(state, &mut shared, slot, a, memory);
    }
    if interface == 1 && matches!(slot, 9 | 10 | 21 | 25) {
        let connected = shared.objects.get(&a.rcx).is_some_and(
            |obj| matches!(&obj.kind,Kind::Device(d) if d.acquired&&d.connected(state)),
        );
        for obj in shared.objects.values_mut() {
            if let Kind::Effect(effect) = &mut obj.kind
                && effect.device == a.rcx
            {
                if connected {
                    effect.update(state)
                } else {
                    effect.stop(state)
                }
            }
        }
    }
    if interface == 1 && matches!(slot, 5 | 6) && matches!(a.rdx, 13 | 14) {
        return friendly_property(state, &mut shared, memory, a, slot == 6);
    }
    let Some(object) = shared.objects.get_mut(&a.rcx) else {
        return INVALID;
    };
    let wide = object.wide;
    if interface == 0 {
        if !matches!(object.kind, Kind::Input) {
            return INVALID;
        }
        return match slot {
            3 => {
                if memory.write_u64(a.r8, 0).is_err() {
                    return INVALID;
                }
                if a.r9 != 0 {
                    return 0x80040110;
                }
                let Some(g) = read_guid(memory, a.rdx) else {
                    return INVALID;
                };
                let Some(identity) = shared
                    .identities(state)
                    .into_iter()
                    .find(|i| guid(i.guid) == g)
                else {
                    return DEVICE_NOT_REGISTERED;
                };
                let Some(ptr) = allocate(
                    &mut shared,
                    memory,
                    Kind::Device(Device::new(identity)),
                    wide,
                ) else {
                    return OOM;
                };
                if memory.write_u64(a.r8, ptr).is_ok() {
                    0
                } else {
                    INVALID
                }
            }
            5 => {
                let Some(g) = read_guid(memory, a.rdx) else {
                    return INVALID;
                };
                if shared.identities(state).iter().any(|i| guid(i.guid) == g) {
                    0
                } else {
                    1
                }
            }
            7 => {
                if a.r8 == 0x800 {
                    0
                } else {
                    INVALID
                }
            }
            8 => {
                let Some(class) = read_guid(memory, a.rdx) else {
                    return INVALID;
                };
                let Some(wanted) = read_name(memory, a.r8, wide) else {
                    return INVALID;
                };
                let Some(d) = shared.identities(state).into_iter().find(|d| {
                    let class_match = class == guid(d.product_guid())
                        || class == guid(d.guid)
                        || class == guid(0x4d1e55b2_f16f_11cf_88cb_001111000030)
                        || d.kind == DeviceKind::Keyboard
                            && class == guid(0x884b96c3_56ef_11d1_bc8c_00a0c91405dd)
                        || d.kind == DeviceKind::Mouse
                            && class == guid(0x378de44c_56ef_11d1_bc8c_00a0c91405dd);
                    let path_match = d.id.is_some_and(|id| {
                        state
                            .gameinput_host()
                            .find_device(id)
                            .ok()
                            .flatten()
                            .is_some_and(|info| {
                                super::hid::device_path(&info).eq_ignore_ascii_case(&wanted)
                            })
                    });
                    class_match
                        && (d.name.eq_ignore_ascii_case(&wanted)
                            || d.product_name.eq_ignore_ascii_case(&wanted)
                            || path_match)
                }) else {
                    return DEVICE_NOT_REGISTERED;
                };
                write(memory, a.r9, &guid(d.guid))
            }
            _ => UNSUPPORTED,
        };
    }
    let Kind::Device(device) = &mut object.kind else {
        return INVALID;
    };
    match slot {
        3 => {
            let mut b = vec![0; 44];
            put(
                &mut b,
                4,
                u32::from(device.connected(state))
                    | if effect::supported(state, device) {
                        0x100
                    } else {
                        0
                    },
            );
            put(&mut b, 8, device.identity.device_type());
            let cs = controls(device.identity.kind);
            put(
                &mut b,
                12,
                cs.iter().filter(|c| c.kind & 3 != 0).count() as u32,
            );
            put(&mut b, 16, cs.iter().filter(|c| c.kind == 4).count() as u32);
            put(
                &mut b,
                20,
                cs.iter().filter(|c| c.kind == 16).count() as u32,
            );
            sized_write(memory, a.rdx, b, 24)
        }
        5 | 6 => property(device, memory, a, slot == 6),
        7 => {
            if device.acquired && device.connected(state) {
                return 1;
            }
            if device.acquired {
                device.acquired = false;
                device.lost = true;
            }
            if device.size == 0 || device.cooperative == 0 {
                return INVALID;
            }
            if !device.connected(state) {
                device.lost = true;
                return INPUT_LOST;
            }
            let current = state
                .gameinput_host()
                .current_reading(device.filter())
                .ok()
                .flatten();
            device.sequence = current.as_ref().map_or(ReadingSequence(0), |r| r.sequence);
            device.values = device
                .mappings
                .iter()
                .map(|m| device.value(m.control, current.as_ref().map(|r| r.state)))
                .collect();
            device.raw_values = device.values.clone();
            if device.relative {
                for (mapping, value) in device.mappings.iter().zip(&mut device.values) {
                    if mapping.control.kind & 3 != 0 {
                        *value = 0;
                    }
                }
            }
            device.events.clear();
            device.overflow = false;
            device.acquired = true;
            device.lost = false;
            0
        }
        8 => {
            let was = device.acquired;
            device.acquired = false;
            device.lost = false;
            device.events.clear();
            for obj in shared.objects.values_mut() {
                if let Kind::Effect(effect) = &mut obj.kind
                    && effect.device == a.rcx
                {
                    effect.stop(state);
                }
            }
            u32::from(!was)
        }
        9 | 10 | 25 => {
            if device.lost {
                return INPUT_LOST;
            }
            if !device.acquired {
                return NOT_ACQUIRED;
            }
            if !device.connected(state) {
                device.acquired = false;
                device.lost = true;
                return INPUT_LOST;
            }
            device.refresh(state);
            match slot {
                9 => {
                    if a.rdx != u64::from(device.size) {
                        return INVALID;
                    }
                    let mut bytes = vec![0; device.size as usize];
                    for offset in &device.absent_pov {
                        put(&mut bytes, *offset as usize, u32::MAX);
                    }
                    for (m, value) in device.mappings.iter().zip(&device.values) {
                        let off = m.offset as usize;
                        let len = m.control.width() as usize;
                        bytes[off..off + len].copy_from_slice(&value.to_le_bytes()[..len]);
                    }
                    let result = write(memory, a.r8, &bytes);
                    if result == 0 && device.relative {
                        for (mapping, value) in device.mappings.iter().zip(&mut device.values) {
                            if mapping.control.kind & 3 != 0 {
                                *value = 0;
                            }
                        }
                    }
                    result
                }
                10 => get_data(device, memory, a),
                _ => 0,
            }
        }
        11 => format(device, memory, a.rdx),
        13 => {
            if device.acquired {
                return ACQUIRED;
            }
            let flags = a.r8 as u32;
            if flags & !0x1f != 0 || !matches!(flags & 3, 1 | 2) || !matches!(flags & 12, 4 | 8) {
                return INVALID;
            }
            if device.identity.kind != DeviceKind::Gamepad && flags & 9 == 9 {
                return UNSUPPORTED;
            }
            device.cooperative = flags;
            0
        }
        14 => {
            let c = controls(device.identity.kind)
                .into_iter()
                .find(|c| match a.r9 {
                    1 => device
                        .mappings
                        .iter()
                        .any(|m| m.offset == a.r8 as u32 && m.control.id() == c.id()),
                    2 => c.id() == a.r8 as u32,
                    _ => false,
                });
            match c {
                Some(mut c) => {
                    if let Some(mapping) = device.mappings.iter().find(|m| m.control.id() == c.id())
                    {
                        c.offset = mapping.offset;
                    }
                    sized_write(memory, a.rdx, c.record(wide), if wide { 552 } else { 292 })
                }
                None => NOT_FOUND,
            }
        }
        15 => sized_write(
            memory,
            a.rdx,
            device.identity.record(wide),
            if wide { 1080 } else { 560 },
        ),
        18 => {
            if memory.write_u64(a.r9, 0).is_err() {
                return INVALID;
            }
            if a.get(4, memory).ok() != Some(0) {
                return INVALID;
            }
            if !effect::supported(state, device) {
                return UNSUPPORTED;
            }
            let Some(g) = read_guid(memory, a.rdx) else {
                return INVALID;
            };
            let Some(effect_guid) = effect::GUIDS.into_iter().find(|value| guid(*value) == g)
            else {
                return UNSUPPORTED;
            };
            let mut effect = effect::Effect::new(a.rcx, device.identity.id.unwrap(), effect_guid);
            if a.r8 != 0 {
                let result = effect.parameters(memory, a.r8, effect::ALL);
                if result != 0 {
                    return result;
                }
            }
            let Some(ptr) = allocate(&mut shared, memory, Kind::Effect(effect), wide) else {
                return OOM;
            };
            let parent = shared.objects.get_mut(&a.rcx).expect("live parent");
            parent.references = parent.references.saturating_add(1);
            if memory.write_u64(a.r9, ptr).is_ok() {
                0
            } else {
                INVALID
            }
        }
        20 => {
            if !effect::supported(state, device) {
                return UNSUPPORTED;
            }
            let Some(g) = read_guid(memory, a.r8) else {
                return INVALID;
            };
            let Some(effect_guid) = effect::GUIDS.into_iter().find(|value| guid(*value) == g)
            else {
                return UNSUPPORTED;
            };
            sized_write(memory, a.rdx, effect::info(effect_guid, wide), 0)
        }
        21 => {
            if !effect::supported(state, device) {
                return UNSUPPORTED;
            }
            let mut flags = 0x13u32;
            for obj in shared.objects.values() {
                if let Kind::Effect(effect) = &obj.kind
                    && effect.device == a.rcx
                {
                    if effect.downloaded() {
                        flags &= !1;
                    }
                    if effect.playing() {
                        flags &= !2;
                    }
                }
            }
            write(memory, a.rdx, &flags.to_le_bytes())
        }
        22 => {
            if !effect::supported(state, device) {
                return UNSUPPORTED;
            }
            if !matches!(a.rdx, 1 | 2) {
                return UNSUPPORTED;
            }
            for obj in shared.objects.values_mut() {
                if let Kind::Effect(effect) = &mut obj.kind
                    && effect.device == a.rcx
                {
                    effect.stop(state);
                    if a.rdx == 1 {
                        effect.reset();
                    }
                }
            }
            0
        }
        _ => UNSUPPORTED,
    }
}
struct EnumTask {
    entry: u64,
    context: u64,
    buffer: u64,
    records: VecDeque<Vec<u8>>,
}
impl EnumTask {
    fn next(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        let Some(record) = self.records.pop_front() else {
            memory.release_heap_allocation(PROCESS_HEAP, self.buffer);
            return Ok(CallbackStep::Return(0));
        };
        if let Err(error) = memory.write_bytes(self.buffer, &record) {
            memory.release_heap_allocation(PROCESS_HEAP, self.buffer);
            return Err(ExitReason::MemoryFault(error));
        }
        Ok(CallbackStep::Call {
            entry: self.entry,
            args: [self.buffer, self.context, 0, 0],
        })
    }
}
impl CallbackTask for EnumTask {
    fn resume(
        &mut self,
        result: u64,
        _teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if result as u32 == 0 {
            self.records.clear();
        }
        self.next(memory)
    }
}
fn enumerate(
    state: &ServicesState,
    device_interface: bool,
    effects: bool,
    a: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let shared = state.dinput8.lock().unwrap();
    let Some(object) = shared.objects.get(&a.rcx) else {
        return Ok(CallbackStart::Return(INVALID.into()));
    };
    let (entry, context, records): (u64, u64, VecDeque<Vec<u8>>) = if device_interface {
        let Kind::Device(device) = &object.kind else {
            return Ok(CallbackStart::Return(INVALID.into()));
        };
        if effects {
            if !effect::supported(state, device) {
                return Ok(CallbackStart::Return(UNSUPPORTED.into()));
            }
            (
                a.rdx,
                a.r8,
                effect::GUIDS
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| a.r9 == 0 || a.r9 == (*i + 1) as u64)
                    .map(|(_, g)| effect::info(g, object.wide))
                    .collect(),
            )
        } else {
            (
                a.rdx,
                a.r8,
                controls(device.identity.kind)
                    .into_iter()
                    .filter(|c| a.r9 == 0 || u64::from(c.kind) & a.r9 != 0)
                    .map(|mut c| {
                        if let Some(mapping) =
                            device.mappings.iter().find(|m| m.control.id() == c.id())
                        {
                            c.offset = mapping.offset;
                        }
                        c.record(object.wide)
                    })
                    .collect(),
            )
        }
    } else {
        let flags = a.get(4, memory).map_err(ExitReason::MemoryFault)?;
        if flags & !0x70101 != 0 {
            return Ok(CallbackStart::Return(INVALID.into()));
        }
        (
            a.r8,
            a.r9,
            shared
                .identities(state)
                .into_iter()
                .filter(|d| match a.rdx {
                    0 => true,
                    1 => false,
                    2 => d.kind == DeviceKind::Mouse,
                    3 => d.kind == DeviceKind::Keyboard,
                    4 => d.kind == DeviceKind::Gamepad,
                    t => t == u64::from(d.device_type() & 255),
                })
                .filter(|d| flags & 0x100 == 0 || effect::supported(state, &Device::new(d.clone())))
                .map(|d| d.record(object.wide))
                .collect(),
        )
    };
    drop(shared);
    if entry == 0 || memory.fetch_instruction_byte(entry).is_err() {
        return Ok(CallbackStart::Return(INVALID.into()));
    }
    if records.is_empty() {
        return Ok(CallbackStart::Return(0));
    }
    let Ok(buffer) = memory.map_heap_allocation(PROCESS_HEAP, records[0].len()) else {
        return Ok(CallbackStart::Return(OOM.into()));
    };
    let mut task = EnumTask {
        entry,
        context,
        buffer,
        records,
    };
    match task.next(memory)? {
        CallbackStep::Call { entry, args } => Ok(CallbackStart::Call {
            entry,
            args,
            task: Box::new(task),
        }),
        CallbackStep::Return(value) => Ok(CallbackStart::Return(value)),
    }
}
const INPUT_NAMES: &[&str] = &[
    "QueryInterface",
    "AddRef",
    "Release",
    "CreateDevice",
    "EnumDevices",
    "GetDeviceStatus",
    "RunControlPanel",
    "Initialize",
    "FindDevice",
    "EnumDevicesBySemantics",
    "ConfigureDevices",
];
const DEVICE_NAMES: &[&str] = &[
    "QueryInterface",
    "AddRef",
    "Release",
    "GetCapabilities",
    "EnumObjects",
    "GetProperty",
    "SetProperty",
    "Acquire",
    "Unacquire",
    "GetDeviceState",
    "GetDeviceData",
    "SetDataFormat",
    "SetEventNotification",
    "SetCooperativeLevel",
    "GetObjectInfo",
    "GetDeviceInfo",
    "RunControlPanel",
    "Initialize",
    "CreateEffect",
    "EnumEffects",
    "GetEffectInfo",
    "GetForceFeedbackState",
    "SendForceFeedbackCommand",
    "EnumCreatedEffectObjects",
    "Escape",
    "Poll",
    "SendDeviceData",
    "EnumEffectsInFile",
    "WriteEffectToFile",
    "BuildActionMap",
    "SetActionMap",
    "GetImageInfo",
];
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    for (interface, names) in [INPUT_NAMES, DEVICE_NAMES, effect::NAMES]
        .into_iter()
        .enumerate()
    {
        let mut entries = Vec::new();
        for (slot, name) in names.iter().enumerate() {
            let symbol = format!(
                "{}{name}",
                match interface {
                    0 => "Input",
                    1 => "Device",
                    _ => "Effect",
                }
            );
            let shared = Arc::clone(state);
            if (slot == 4 && interface != 2) || (slot == 19 && interface == 1) {
                registry.register_callback_task(
                    PRIVATE,
                    &symbol,
                    ServiceStatus::Partial,
                    move |a, _, memory, _| {
                        enumerate(&shared, interface == 1, slot == 19, a, memory)
                    },
                );
            } else {
                registry.register_with_status(
                    PRIVATE,
                    &symbol,
                    ServiceStatus::Partial,
                    move |a, _, memory| Ok(method(&shared, interface, slot, a, memory).into()),
                );
            }
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(PRIVATE, &symbol)
                        .expect("DirectInput method"),
                ),
            );
        }
        state.dinput8.lock().unwrap().tables[interface] = entries;
    }
}

#[cfg(test)]
mod tests;
