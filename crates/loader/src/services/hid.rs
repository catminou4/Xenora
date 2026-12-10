// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic HID collections derived from the session's GameInput devices.

use super::{GuestObject, ServicesState};
use crate::{
    ExitReason,
    memory::{GuestMemory, PROCESS_HEAP},
    runtime::ServiceContext,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use xenora_gameinput::{
    DeviceFilter, DeviceId, DeviceInfo, InputReading, InputState, ReadingSequence,
};
use xenora_hid::{Descriptor, DeviceKind, ReportKind, Usage};

pub(super) const HID_GUID: [u8; 16] = [
    0xb2, 0x55, 0x1e, 0x4d, 0x6f, 0xf1, 0xcf, 0x11, 0x88, 0xcb, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30,
];
const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const NOACCESS: u32 = 998;
const DISCONNECTED: u32 = 1167;
const INSUFFICIENT_BUFFER: u32 = 122;
const ACCESS_DENIED: u32 = 5;
const NOT_SUPPORTED: u32 = 50;
const OUT_OF_MEMORY: u32 = 8;
const MAX_OBJECTS: usize = 512;

const SUCCESS: u32 = 0x0011_0000;
const INVALID_PREPARSED: u32 = 0xc011_0001;
const INVALID_REPORT_TYPE: u32 = 0xc011_0002;
const INVALID_REPORT_LENGTH: u32 = 0xc011_0003;
const USAGE_NOT_FOUND: u32 = 0xc011_0004;
const BUFFER_TOO_SMALL: u32 = 0xc011_0007;
const INCOMPATIBLE_REPORT_ID: u32 = 0xc011_000a;
const INVALID_PARAMETER_HID: u32 = 0xc000_000d; // STATUS_INVALID_PARAMETER
const VALUE_OUT_OF_RANGE: u32 = 0xc011_0005;
const NULL_VALUE: u32 = 0x8011_0001;
const BUTTON_NOT_PRESSED: u32 = 0xc011_000f;
const REPORT_DOES_NOT_EXIST: u32 = 0xc011_0010;

type Outcome<T> = Result<T, ExitReason>;

#[derive(Clone)]
pub(super) struct OpenHid {
    pub(super) device: DeviceId,
    pub(super) access: u32,
    pub(super) share: u32,
    pub(super) overlapped: bool,
    cursor: Arc<Mutex<Option<ReadingSequence>>>,
}

impl OpenHid {
    pub(super) fn new(device: DeviceId, access: u32, share: u32, overlapped: bool) -> Self {
        Self {
            device,
            access,
            share,
            overlapped,
            cursor: Arc::new(Mutex::new(None)),
        }
    }
}

#[derive(Default)]
pub(super) struct HidState {
    pub(super) setup_sets: BTreeMap<u64, super::setupapi::SetupSet>,
    preparsed: BTreeMap<(u32, u64), (DeviceKind, bool, u64)>,
    saved: BTreeMap<(DeviceId, u32, u8), Vec<u8>>,
    input_buffers: BTreeMap<DeviceId, u32>,
}

impl HidState {
    pub(super) fn token(&mut self) -> Option<u64> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let next = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 0x00ff_ffff_ffff).then_some(n + 1)
            })
            .ok()?;
        Some(0x4849_4400_0000_0000 | next)
    }
}

fn prune_state(hid: &mut HidState, state: &ServicesState) -> Result<(), u32> {
    let connected = connected_devices(state)?
        .into_iter()
        .map(|info| info.id)
        .collect::<std::collections::BTreeSet<_>>();
    hid.saved.retain(|(id, _, _), _| connected.contains(id));
    hid.input_buffers.retain(|id, _| connected.contains(id));
    Ok(())
}

pub(super) fn device_path(info: &DeviceInfo) -> String {
    format!(
        r"\\?\hid#vid_{:04x}&pid_{:04x}#xenora_{:016x}#{{4d1e55b2-f16f-11cf-88cb-001111000030}}",
        info.vendor_id, info.product_id, info.id.0
    )
}

pub(super) fn connected_devices(state: &ServicesState) -> Result<Vec<DeviceInfo>, u32> {
    Ok(state
        .gameinput_host()
        .devices()
        .map_err(|_| DISCONNECTED)?
        .into_iter()
        .filter(|info| info.connected)
        .collect())
}

pub(super) fn device_for_path(state: &ServicesState, path: &str) -> Option<DeviceId> {
    connected_devices(state)
        .ok()?
        .iter()
        .find(|info| device_path(info).eq_ignore_ascii_case(path))
        .map(|info| info.id)
}

fn device_info(state: &ServicesState, id: DeviceId) -> Result<DeviceInfo, u32> {
    state
        .gameinput_host()
        .find_device(id)
        .ok()
        .flatten()
        .filter(|info| info.connected)
        .ok_or(DISCONNECTED)
}

fn kind(info: &DeviceInfo) -> DeviceKind {
    match info.kind {
        xenora_gameinput::DeviceKind::Gamepad => DeviceKind::Gamepad,
        xenora_gameinput::DeviceKind::Keyboard => DeviceKind::Keyboard,
        xenora_gameinput::DeviceKind::Mouse => DeviceKind::Mouse,
    }
}

fn descriptor(kind: DeviceKind) -> Descriptor {
    Descriptor::parse(kind.descriptor_bytes()).expect("valid static HID descriptor")
}

fn handle(state: &ServicesState, handle: u64) -> Result<OpenHid, u32> {
    let objects = state.objects.lock().expect("guest object state");
    match objects.owned_handle(handle, state.process_id) {
        Some(GuestObject::Hid(open)) => Ok(open.clone()),
        _ => Err(INVALID_HANDLE),
    }
}

fn default_feature(report: &xenora_hid::Report) -> Vec<u8> {
    let mut bytes = report.new_windows_buffer();
    if report.id == 3 && bytes.len() == 2 {
        bytes[1] = 255;
    }
    bytes
}

fn report_kind(value: u32) -> Option<ReportKind> {
    match value {
        0 => Some(ReportKind::Input),
        1 => Some(ReportKind::Output),
        2 => Some(ReportKind::Feature),
        _ => None,
    }
}

fn usage(page: u16, id: u16) -> Usage {
    Usage { page, id }
}

fn input_report(info: &DeviceInfo, reading: Option<InputReading>) -> Result<Vec<u8>, u32> {
    let desc = descriptor(kind(info));
    let report = desc
        .reports
        .iter()
        .find(|r| r.kind == ReportKind::Input)
        .ok_or(NOT_SUPPORTED)?;
    let mut bytes = report.new_windows_buffer();
    if kind(info) == DeviceKind::Gamepad {
        report
            .set_value(&mut bytes, usage(1, 0x39), 8)
            .map_err(|_| INVALID_PARAMETER)?;
    }
    let Some(reading) = reading else {
        return Ok(bytes);
    };
    match reading.state {
        InputState::Gamepad(pad) => {
            let buttons = (0..10)
                .filter(|bit| pad.buttons & (1 << bit) != 0)
                .map(|bit| usage(9, bit + 1))
                .collect::<Vec<_>>();
            report
                .set_pressed_usages(&mut bytes, 9, &buttons)
                .map_err(|_| INVALID_PARAMETER)?;
            for (id, value) in [
                (0x30, i64::from(pad.left_thumb_x)),
                (0x31, i64::from(pad.left_thumb_y)),
                (0x32, i64::from(pad.right_thumb_x)),
                (0x35, i64::from(pad.right_thumb_y)),
                (0x33, i64::from(pad.left_trigger / 257)),
                (0x34, i64::from(pad.right_trigger / 257)),
            ] {
                report
                    .set_value(&mut bytes, usage(1, id), value)
                    .map_err(|_| INVALID_PARAMETER)?;
            }
            let hat = match (pad.buttons >> 10) & 15 {
                1 => 0,
                9 => 1,
                8 => 2,
                10 => 3,
                2 => 4,
                6 => 5,
                4 => 6,
                5 => 7,
                _ => 8,
            };
            report
                .set_value(&mut bytes, usage(1, 0x39), hat)
                .map_err(|_| INVALID_PARAMETER)?;
        }
        InputState::Mouse(mouse) => {
            let buttons = (0..5)
                .filter(|bit| mouse.buttons & (1 << bit) != 0)
                .map(|bit| usage(9, bit + 1))
                .collect::<Vec<_>>();
            report
                .set_pressed_usages(&mut bytes, 9, &buttons)
                .map_err(|_| INVALID_PARAMETER)?;
            for (id, value) in [(0x30, mouse.x), (0x31, mouse.y), (0x38, mouse.wheel)] {
                let u = usage(1, id);
                let field = report
                    .fields
                    .iter()
                    .find(|f| f.usages.contains(&u))
                    .ok_or(NOT_SUPPORTED)?;
                report
                    .set_value(
                        &mut bytes,
                        u,
                        i64::from(value).clamp(field.logical_min, field.logical_max),
                    )
                    .map_err(|_| INVALID_PARAMETER)?;
            }
        }
        InputState::Keyboard(keyboard) => {
            let pressed = (0..=255u8)
                .filter(|key| keyboard.key_down(*key))
                .filter(|key| match key {
                    0x10 => !(keyboard.key_down(0xa0) || keyboard.key_down(0xa1)),
                    0x11 => !(keyboard.key_down(0xa2) || keyboard.key_down(0xa3)),
                    0x12 => !(keyboard.key_down(0xa4) || keyboard.key_down(0xa5)),
                    _ => true,
                })
                .filter_map(vk_usage)
                .map(|id| usage(7, id))
                .collect::<Vec<_>>();
            if pressed.iter().filter(|u| u.id < 0xe0).count() > 6 {
                let modifiers = pressed
                    .into_iter()
                    .filter(|u| u.id >= 0xe0)
                    .collect::<Vec<_>>();
                report
                    .set_pressed_usages(&mut bytes, 7, &modifiers)
                    .map_err(|_| INVALID_PARAMETER)?;
                bytes[3..9].fill(1);
            } else {
                report
                    .set_pressed_usages(&mut bytes, 7, &pressed)
                    .map_err(|_| INVALID_PARAMETER)?;
            }
        }
    }
    Ok(bytes)
}

// Public Windows virtual key values mapped to USB keyboard usages.
fn vk_usage(key: u8) -> Option<u16> {
    Some(match key {
        0x41..=0x5a => u16::from(key - 0x41) + 4,
        0x31..=0x39 => u16::from(key - 0x31) + 0x1e,
        0x30 => 0x27,
        0x0d => 0x28,
        0x1b => 0x29,
        0x08 => 0x2a,
        0x09 => 0x2b,
        0x20 => 0x2c,
        // Synthetic US-layout OEM keys. Virtual keys do not encode a host
        // physical key location independently of the selected layout.
        0xbd => 0x2d,
        0xbb => 0x2e,
        0xdb => 0x2f,
        0xdd => 0x30,
        0xdc => 0x31,
        0xba => 0x33,
        0xde => 0x34,
        0xc0 => 0x35,
        0xbc => 0x36,
        0xbe => 0x37,
        0xbf => 0x38,
        0x14 => 0x39,
        0x70..=0x7b => u16::from(key - 0x70) + 0x3a,
        0x2c => 0x46,
        0x91 => 0x47,
        0x13 => 0x48,
        0x2d => 0x49,
        0x24 => 0x4a,
        0x21 => 0x4b,
        0x2e => 0x4c,
        0x23 => 0x4d,
        0x22 => 0x4e,
        0x90 => 0x53,
        0x6f => 0x54,
        0x6a => 0x55,
        0x6d => 0x56,
        0x6b => 0x57,
        0x61..=0x69 => u16::from(key - 0x61) + 0x59,
        0x60 => 0x62,
        0x6e => 0x63,
        0x5d => 0x65,
        0x25 => 0x50,
        0x26 => 0x52,
        0x27 => 0x4f,
        0x28 => 0x51,
        0x11 | 0xa2 => 0xe0,
        0x10 | 0xa0 => 0xe1,
        0x12 | 0xa4 => 0xe2,
        0x5b => 0xe3,
        0xa3 => 0xe4,
        0xa1 => 0xe5,
        0xa5 => 0xe6,
        0x5c => 0xe7,
        _ => return None,
    })
}

pub(super) fn read_report(
    state: &ServicesState,
    open: &OpenHid,
    memory: &mut GuestMemory,
    destination: u64,
    count: u32,
) -> Result<u32, u32> {
    if open.access & 0x8000_0000 == 0 {
        return Err(ACCESS_DENIED);
    }
    let info = device_info(state, open.device)?;
    let filter = DeviceFilter::Device(info.id);
    let mut cursor = open.cursor.lock().expect("HID read cursor");
    let host = state.gameinput_host();
    // Retained GameInput history is bounded already. Drop older unread reports
    // if the configured HID queue is shorter than the source history.
    let capacity = state
        .hid
        .lock()
        .expect("HID state")
        .input_buffers
        .get(&open.device)
        .copied()
        .unwrap_or(32);
    let reading = match *cursor {
        Some(anchor) => {
            let mut oldest = host.current_reading(filter).map_err(|_| DISCONNECTED)?;
            for _ in 1..capacity {
                let Some(sequence) = oldest.as_ref().map(|r| r.sequence) else {
                    break;
                };
                let previous = host
                    .previous_reading(sequence, filter)
                    .map_err(|_| DISCONNECTED)?;
                if let Some(previous) = previous {
                    oldest = Some(previous);
                } else {
                    break;
                }
            }
            let anchor = oldest
                .as_ref()
                .filter(|r| r.sequence > anchor)
                .map(|r| ReadingSequence(r.sequence.0 - 1))
                .unwrap_or(anchor);
            host.next_reading(anchor, filter)
                .map_err(|_| DISCONNECTED)?
                .ok_or(232u32)
                .map(Some)?
        }
        None => host.current_reading(filter).map_err(|_| DISCONNECTED)?,
    };
    let sequence = reading
        .as_ref()
        .map(|r| r.sequence)
        .unwrap_or(ReadingSequence(0));
    let bytes = input_report(&info, reading)?;
    if (count as usize) < bytes.len() {
        return Err(INSUFFICIENT_BUFFER);
    }
    memory
        .write_bytes(destination, &bytes)
        .map_err(|_| NOACCESS)?;
    *cursor = Some(sequence);
    Ok(bytes.len() as u32)
}

fn set_report(
    state: &ServicesState,
    open: &OpenHid,
    memory: &GuestMemory,
    source: u64,
    count: u32,
    report_kind: ReportKind,
) -> Result<u32, u32> {
    if open.access & 0x4000_0000 == 0 {
        return Err(ACCESS_DENIED);
    }
    let info = device_info(state, open.device)?;
    let desc = descriptor(kind(&info));
    if count == 0 {
        return Err(INVALID_PARAMETER);
    }
    let id = memory.read_u8(source).map_err(|_| NOACCESS)?;
    let report = desc.report(report_kind, id).ok_or(INVALID_PARAMETER)?;
    if count as usize != report.windows_len() {
        return Err(INVALID_PARAMETER);
    }
    let mut bytes = vec![0; count as usize];
    memory
        .read_bytes(source, &mut bytes)
        .map_err(|_| NOACCESS)?;
    let rumble = {
        let mut hid = state.hid.lock().expect("HID state");
        prune_state(&mut hid, state)?;
        hid.saved.insert(
            (
                open.device,
                if report_kind == ReportKind::Output {
                    1
                } else {
                    2
                },
                id,
            ),
            bytes,
        );
        if kind(&info) == DeviceKind::Gamepad {
            let magnitude = hid
                .saved
                .get(&(open.device, 1, 2))
                .map(|bytes| u16::from_le_bytes([bytes[1], bytes[2]]))
                .unwrap_or(0);
            let gain = hid
                .saved
                .get(&(open.device, 2, 3))
                .map(|bytes| bytes[1])
                .unwrap_or(255);
            Some(f32::from(magnitude) / 65535.0 * f32::from(gain) / 255.0)
        } else {
            None
        }
    };
    // The synthetic periodic PID report maps its magnitude to equal low
    // and high frequency rumble. Phase is retained, not synthesized.
    if let Some(amount) = rumble {
        state.set_gameinput_rumble(open.device, amount, amount);
    }
    Ok(count)
}

pub(super) fn write_report(
    state: &ServicesState,
    open: &OpenHid,
    memory: &GuestMemory,
    source: u64,
    count: u32,
) -> Result<u32, u32> {
    set_report(state, open, memory, source, count, ReportKind::Output)
}

fn win_bool(context: &ServiceContext<'_>, result: Result<(), u32>) -> Outcome<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(code) => context.state.fail(context.teb, code, false),
    }
}

pub(crate) fn hid_get_guid(context: &mut ServiceContext<'_>, output: u64) -> Outcome<()> {
    context
        .memory
        .write_bytes(output, &HID_GUID)
        .map_err(ExitReason::MemoryFault)
}

pub(crate) fn hid_get_attributes(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        let info = device_info(context.state, open.device)?;
        if context.memory.read_u32(output).map_err(|_| NOACCESS)? != 12 {
            return Err(INVALID_PARAMETER);
        }
        let mut bytes = [0; 12];
        bytes[..4].copy_from_slice(&12u32.to_le_bytes());
        bytes[4..6].copy_from_slice(&info.vendor_id.to_le_bytes());
        bytes[6..8].copy_from_slice(&info.product_id.to_le_bytes());
        bytes[8..10].copy_from_slice(&0x0100u16.to_le_bytes());
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)
    })();
    win_bool(context, result)
}

fn hid_string(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
    which: u32,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        let info = device_info(context.state, open.device)?;
        let text = match which {
            1 => "Xenora".to_owned(),
            2 => info.name,
            3 => format!("{:016x}", info.id.0),
            _ => return Err(INVALID_PARAMETER),
        };
        let bytes = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        if (count as usize) < bytes.len() {
            return Err(INSUFFICIENT_BUFFER);
        }
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)
    })();
    win_bool(context, result)
}

pub(crate) fn hid_get_manufacturer(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    hid_string(context, h, output, count, 1)
}
pub(crate) fn hid_get_product(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    hid_string(context, h, output, count, 2)
}
pub(crate) fn hid_get_serial(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    hid_string(context, h, output, count, 3)
}
pub(crate) fn hid_get_indexed_string(
    context: &mut ServiceContext<'_>,
    h: u64,
    index: u32,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    hid_string(context, h, output, count, index)
}

pub(crate) fn hid_get_preparsed(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        let info = device_info(context.state, open.device)?;
        context
            .memory
            .check_write(output, 8)
            .map_err(|_| NOACCESS)?;
        let mut state = context.state.hid.lock().expect("HID state");
        if state.preparsed.len() >= MAX_OBJECTS {
            return Err(OUT_OF_MEMORY);
        }
        let token = state.token().ok_or(OUT_OF_MEMORY)?;
        let address = context
            .memory
            .map_heap_allocation(PROCESS_HEAP, 8)
            .map_err(|_| OUT_OF_MEMORY)?;
        if context.memory.write_u64(address, token).is_err()
            || context.memory.write_u64(output, address).is_err()
        {
            context
                .memory
                .release_heap_allocation(PROCESS_HEAP, address);
            return Err(NOACCESS);
        }
        state.preparsed.insert(
            (context.state.process_id, address),
            (kind(&info), true, token),
        );
        Ok(())
    })();
    win_bool(context, result)
}

pub(crate) fn hid_free_preparsed(context: &mut ServiceContext<'_>, address: u64) -> Outcome<bool> {
    let result = (|| {
        let mut state = context.state.hid.lock().expect("HID state");
        let key = (context.state.process_id, address);
        let (_, owned, expected) = state.preparsed.get(&key).ok_or(INVALID_PARAMETER)?;
        if !owned || context.memory.read_u64(address).map_err(|_| NOACCESS)? != *expected {
            return Err(INVALID_PARAMETER);
        }
        if !context
            .memory
            .release_heap_allocation(PROCESS_HEAP, address)
        {
            return Err(INVALID_PARAMETER);
        }
        state.preparsed.remove(&key);
        Ok(())
    })();
    win_bool(context, result)
}

pub(crate) fn hid_get_input_report(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        if open.access & 0x8000_0000 == 0 {
            return Err(ACCESS_DENIED);
        }
        let info = device_info(context.state, open.device)?;
        let reading = context
            .state
            .gameinput_host()
            .current_reading(DeviceFilter::Device(info.id))
            .map_err(|_| DISCONNECTED)?;
        let bytes = input_report(&info, reading)?;
        if count as usize != bytes.len() {
            return Err(INVALID_PARAMETER);
        }
        let id = context.memory.read_u8(output).map_err(|_| NOACCESS)?;
        if id != bytes[0] {
            return Err(INVALID_PARAMETER);
        }
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)
    })();
    win_bool(context, result)
}

pub(crate) fn hid_set_output_report(
    context: &mut ServiceContext<'_>,
    h: u64,
    source: u64,
    count: u32,
) -> Outcome<bool> {
    let result = handle(context.state, h)
        .and_then(|open| {
            set_report(
                context.state,
                &open,
                context.memory,
                source,
                count,
                ReportKind::Output,
            )
        })
        .map(|_| ());
    win_bool(context, result)
}

pub(crate) fn hid_set_feature(
    context: &mut ServiceContext<'_>,
    h: u64,
    source: u64,
    count: u32,
) -> Outcome<bool> {
    let result = handle(context.state, h)
        .and_then(|open| {
            set_report(
                context.state,
                &open,
                context.memory,
                source,
                count,
                ReportKind::Feature,
            )
        })
        .map(|_| ());
    win_bool(context, result)
}

pub(crate) fn hid_get_feature(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
    count: u32,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        if open.access & 0x8000_0000 == 0 {
            return Err(ACCESS_DENIED);
        }
        let info = device_info(context.state, open.device)?;
        let desc = descriptor(kind(&info));
        let id = context.memory.read_u8(output).map_err(|_| NOACCESS)?;
        let report = desc
            .report(ReportKind::Feature, id)
            .ok_or(INVALID_PARAMETER)?;
        if count as usize != report.windows_len() {
            return Err(INVALID_PARAMETER);
        }
        let state = context.state.hid.lock().expect("HID state");
        let bytes = state
            .saved
            .get(&(open.device, 2, id))
            .cloned()
            .unwrap_or_else(|| default_feature(report));
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)
    })();
    win_bool(context, result)
}

pub(crate) fn hid_get_buffers(
    context: &mut ServiceContext<'_>,
    h: u64,
    output: u64,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        device_info(context.state, open.device)?;
        let buffers = context
            .state
            .hid
            .lock()
            .expect("HID state")
            .input_buffers
            .get(&open.device)
            .copied()
            .unwrap_or(32);
        context
            .memory
            .write_u32(output, buffers)
            .map_err(|_| NOACCESS)
    })();
    win_bool(context, result)
}

pub(crate) fn hid_set_buffers(
    context: &mut ServiceContext<'_>,
    h: u64,
    count: u32,
) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        device_info(context.state, open.device)?;
        if !(2..=512).contains(&count) {
            return Err(INVALID_PARAMETER);
        }
        let mut hid = context.state.hid.lock().expect("HID state");
        prune_state(&mut hid, context.state)?;
        hid.input_buffers.insert(open.device, count);
        Ok(())
    })();
    win_bool(context, result)
}

pub(crate) fn hid_flush_queue(context: &mut ServiceContext<'_>, h: u64) -> Outcome<bool> {
    let result = (|| {
        let open = handle(context.state, h)?;
        let info = device_info(context.state, open.device)?;
        let reading = context
            .state
            .gameinput_host()
            .current_reading(DeviceFilter::Device(info.id))
            .map_err(|_| DISCONNECTED)?;
        *open.cursor.lock().expect("HID read cursor") =
            Some(reading.map(|r| r.sequence).unwrap_or(ReadingSequence(0)));
        Ok(())
    })();
    win_bool(context, result)
}

fn preparsed(context: &ServiceContext<'_>, address: u64) -> Result<(DeviceKind, Descriptor), u32> {
    let marker = context
        .memory
        .read_u64(address)
        .map_err(|_| INVALID_PREPARSED)?;
    let (kind, _, expected) = *context
        .state
        .hid
        .lock()
        .expect("HID state")
        .preparsed
        .get(&(context.state.process_id, address))
        .ok_or(INVALID_PREPARSED)?;
    if marker != expected {
        return Err(INVALID_PREPARSED);
    }
    Ok((kind, descriptor(kind)))
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn button_field(field: &xenora_hid::Field) -> bool {
    field.is_button()
}
fn value_field(field: &xenora_hid::Field) -> bool {
    !field.is_constant() && !field.is_button()
}

pub(crate) fn hidp_get_caps(
    context: &mut ServiceContext<'_>,
    token: u64,
    output: u64,
) -> Outcome<u32> {
    let (kind, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(status) => return Ok(status),
    };
    let mut bytes = [0; 64];
    put16(
        &mut bytes,
        0,
        match kind {
            DeviceKind::Mouse => 2,
            DeviceKind::Keyboard => 6,
            DeviceKind::Gamepad => 5,
        },
    );
    put16(&mut bytes, 2, 1);
    put16(&mut bytes, 44, desc.collections.len() as u16);
    for (i, kind) in [ReportKind::Input, ReportKind::Output, ReportKind::Feature]
        .into_iter()
        .enumerate()
    {
        let reports = desc
            .reports
            .iter()
            .filter(|r| r.kind == kind)
            .collect::<Vec<_>>();
        let length = reports.iter().map(|r| r.windows_len()).max().unwrap_or(0);
        let fields = reports.iter().flat_map(|r| r.fields.iter());
        put16(&mut bytes, 4 + i * 2, length as u16);
        put16(
            &mut bytes,
            46 + i * 6,
            fields.clone().filter(|f| button_field(f)).count() as u16,
        );
        put16(
            &mut bytes,
            48 + i * 6,
            fields
                .clone()
                .filter(|f| value_field(f))
                .map(|f| f.usages.len())
                .sum::<usize>() as u16,
        );
        put16(
            &mut bytes,
            50 + i * 6,
            fields
                .filter(|f| f.flags & 1 == 0)
                .map(|f| f.usages.len())
                .sum::<usize>() as u16,
        );
    }
    Ok(if context.memory.write_bytes(output, &bytes).is_ok() {
        SUCCESS
    } else {
        INVALID_PARAMETER_HID
    })
}

fn caps(
    context: &mut ServiceContext<'_>,
    typ: u32,
    output: u64,
    count: u64,
    token: u64,
    buttons: bool,
) -> Outcome<u32> {
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let Some(kind) = report_kind(typ) else {
        return Ok(INVALID_REPORT_TYPE);
    };
    let mut records = Vec::new();
    let mut data_index = 0u16;
    for report in desc.reports.iter().filter(|r| r.kind == kind) {
        for field in report.fields.iter().filter(|f| f.flags & 1 == 0) {
            let first = data_index;
            data_index += field.usages.len() as u16;
            if button_field(field) != buttons || field.usages.is_empty() {
                continue;
            }
            let groups = if buttons {
                vec![field.usages.as_slice()]
            } else {
                field.usages.chunks(1).collect::<Vec<_>>()
            };
            for (offset, group) in groups.into_iter().enumerate() {
                let mut bytes = [0; 72];
                let min = group.first().unwrap();
                let max = group.last().unwrap();
                put16(&mut bytes, 0, min.page);
                bytes[2] = report.id;
                put16(&mut bytes, 4, field.flags as u16);
                put16(&mut bytes, 6, field.collection.unwrap_or(0) as u16);
                bytes[12] = u8::from(group.len() > 1);
                if let Some(collection) = field
                    .collection
                    .and_then(|idx| desc.collections.get(idx))
                    .and_then(|c| c.usage)
                {
                    put16(&mut bytes, 8, collection.id);
                    put16(&mut bytes, 10, collection.page);
                }
                bytes[15] = u8::from(field.flags & 4 == 0);
                if !buttons {
                    bytes[16] = u8::from(field.flags & 0x40 != 0);
                    put16(&mut bytes, 18, u16::from(field.bit_size));
                    put16(&mut bytes, 20, 1);
                    put32(&mut bytes, 32, field.unit_exponent as i32 as u32);
                    put32(&mut bytes, 36, field.unit);
                    put32(&mut bytes, 40, field.logical_min as u32);
                    put32(&mut bytes, 44, field.logical_max as u32);
                    put32(&mut bytes, 48, field.physical_min as u32);
                    put32(&mut bytes, 52, field.physical_max as u32);
                }
                put16(&mut bytes, 56, min.id);
                if group.len() > 1 {
                    put16(&mut bytes, 58, max.id);
                }
                put16(&mut bytes, 68, first + offset as u16);
                if group.len() > 1 {
                    put16(&mut bytes, 70, data_index - 1);
                }
                records.extend_from_slice(&bytes);
            }
        }
    }
    let required = (records.len() / 72) as u16;
    let Ok(capacity) = context.memory.read_u16(count) else {
        return Ok(INVALID_PARAMETER_HID);
    };
    if context.memory.check_write(count, 2).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    if capacity < required {
        let _ = context.memory.write_u16(count, required);
        return Ok(BUFFER_TOO_SMALL);
    }
    if !records.is_empty() && context.memory.write_bytes(output, &records).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let _ = context.memory.write_u16(count, required);
    Ok(SUCCESS)
}

pub(crate) fn hidp_get_button_caps(
    context: &mut ServiceContext<'_>,
    typ: u32,
    output: u64,
    count: u64,
    token: u64,
) -> Outcome<u32> {
    caps(context, typ, output, count, token, true)
}
pub(crate) fn hidp_get_value_caps(
    context: &mut ServiceContext<'_>,
    typ: u32,
    output: u64,
    count: u64,
    token: u64,
) -> Outcome<u32> {
    caps(context, typ, output, count, token, false)
}

fn read_report_data(
    context: &ServiceContext<'_>,
    desc: &Descriptor,
    typ: u32,
    pointer: u64,
    length: u32,
) -> Result<(xenora_hid::Report, Vec<u8>), u32> {
    let kind = report_kind(typ).ok_or(INVALID_REPORT_TYPE)?;
    if !desc.reports.iter().any(|report| report.kind == kind) {
        return Err(REPORT_DOES_NOT_EXIST);
    }
    if length == 0 {
        return Err(INVALID_REPORT_LENGTH);
    }
    let id = context
        .memory
        .read_u8(pointer)
        .map_err(|_| INVALID_PARAMETER_HID)?;
    let report = desc.report(kind, id).ok_or(INCOMPATIBLE_REPORT_ID)?;
    if length as usize != report.windows_len() {
        return Err(INVALID_REPORT_LENGTH);
    }
    let mut data = vec![0; length as usize];
    context
        .memory
        .read_bytes(pointer, &mut data)
        .map_err(|_| INVALID_PARAMETER_HID)?;
    Ok((report.clone(), data))
}

pub(crate) fn hidp_initialize_report(
    context: &mut ServiceContext<'_>,
    typ: u32,
    id: u32,
    token: u64,
    output: u64,
    length: u32,
) -> Outcome<u32> {
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let Some(kind) = report_kind(typ) else {
        return Ok(INVALID_REPORT_TYPE);
    };
    let Some(report) = desc.report(kind, id as u8) else {
        return Ok(REPORT_DOES_NOT_EXIST);
    };
    if length as usize != report.windows_len() {
        return Ok(INVALID_REPORT_LENGTH);
    }
    Ok(
        if context
            .memory
            .write_bytes(output, &report.new_windows_buffer())
            .is_ok()
        {
            SUCCESS
        } else {
            INVALID_PARAMETER_HID
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_get_usages(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    output: u64,
    count: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let matches = |f: &xenora_hid::Field| {
        button_field(f) && (link == 0 || f.collection == Some(link as usize))
    };
    if !report
        .fields
        .iter()
        .any(|f| matches(f) && f.usages.iter().any(|u| u.page == page as u16))
    {
        return Ok(USAGE_NOT_FOUND);
    }
    let Ok(mut usages) = report.pressed_usages(&data, page as u16) else {
        return Ok(USAGE_NOT_FOUND);
    };
    usages.retain(|u| {
        report
            .fields
            .iter()
            .any(|f| matches(f) && f.usages.contains(u))
    });
    let Ok(capacity) = context.memory.read_u32(count) else {
        return Ok(INVALID_PARAMETER_HID);
    };
    if context.memory.check_write(count, 4).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let needed = usages.len() as u32;
    if capacity < needed {
        let _ = context.memory.write_u32(count, needed);
        return Ok(BUFFER_TOO_SMALL);
    }
    let bytes = usages
        .iter()
        .flat_map(|u| u.id.to_le_bytes())
        .collect::<Vec<_>>();
    if !bytes.is_empty() && context.memory.write_bytes(output, &bytes).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let _ = context.memory.write_u32(count, needed);
    Ok(SUCCESS)
}

#[allow(clippy::too_many_arguments)]
fn change_usages(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    input: u64,
    count: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
    set: bool,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, mut data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let count_ptr = count;
    let Ok(count) = context.memory.read_u32(count_ptr) else {
        return Ok(INVALID_PARAMETER_HID);
    };
    if count > 256
        || context.memory.check_write(count_ptr, 4).is_err()
        || context
            .memory
            .check_write(report_ptr, length as usize)
            .is_err()
    {
        return Ok(INVALID_PARAMETER_HID);
    }
    let mut bytes = vec![0; count as usize * 2];
    if context.memory.read_bytes(input, &mut bytes).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let Ok(mut usages) = report.pressed_usages(&data, page as u16) else {
        return Ok(USAGE_NOT_FOUND);
    };
    for (index, item) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let u = usage(page as u16, u16::from_le_bytes(*item));
        let exists = report.fields.iter().any(|f| {
            button_field(f)
                && f.usages.contains(&u)
                && (link == 0 || f.collection == Some(link as usize))
        });
        let error = if !exists {
            Some(USAGE_NOT_FOUND)
        } else if !set && !usages.contains(&u) {
            Some(BUTTON_NOT_PRESSED)
        } else {
            if set && !usages.contains(&u) {
                usages.push(u);
            }
            if !set {
                usages.retain(|existing| *existing != u);
            }
            report
                .set_pressed_usages(&mut data, page as u16, &usages)
                .err()
                .map(|error| {
                    if error == xenora_hid::Error::ArrayFull {
                        BUFFER_TOO_SMALL
                    } else {
                        USAGE_NOT_FOUND
                    }
                })
        };
        if let Some(status) = error {
            let _ = context.memory.write_bytes(report_ptr, &data);
            let _ = context.memory.write_u32(count_ptr, index as u32);
            return Ok(status);
        }
    }
    Ok(if context.memory.write_bytes(report_ptr, &data).is_ok() {
        SUCCESS
    } else {
        INVALID_PARAMETER_HID
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_set_usages(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    input: u64,
    count: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    change_usages(
        context, typ, page, link, input, count, token, report_ptr, length, true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_unset_usages(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    input: u64,
    count: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    change_usages(
        context, typ, page, link, input, count, token, report_ptr, length, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_get_usage_value(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    id: u32,
    output: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let u = usage(page as u16, id as u16);
    let Some(field) = report.fields.iter().find(|f| {
        value_field(f)
            && f.usages.contains(&u)
            && (link == 0 || f.collection == Some(link as usize))
    }) else {
        return Ok(USAGE_NOT_FOUND);
    };
    let Ok(value) = report.get_value(&data, u) else {
        return Ok(USAGE_NOT_FOUND);
    };
    let mask = if field.bit_size >= 32 {
        u32::MAX
    } else {
        (1u32 << field.bit_size) - 1
    };
    Ok(
        if context
            .memory
            .write_u32(output, (value as u32) & mask)
            .is_ok()
        {
            SUCCESS
        } else {
            INVALID_PARAMETER_HID
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_set_usage_value(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    id: u32,
    value: u32,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, mut data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let u = usage(page as u16, id as u16);
    let Some(field) = report.fields.iter().find(|f| {
        value_field(f)
            && f.usages.contains(&u)
            && (link == 0 || f.collection == Some(link as usize))
    }) else {
        return Ok(USAGE_NOT_FOUND);
    };
    let value = if field.logical_min < 0 && field.bit_size <= 32 {
        let shift = 32 - field.bit_size;
        i64::from(((value << shift) as i32) >> shift)
    } else {
        i64::from(value)
    };
    if report.set_value(&mut data, u, value).is_err() {
        return Ok(VALUE_OUT_OF_RANGE);
    }
    Ok(if context.memory.write_bytes(report_ptr, &data).is_ok() {
        SUCCESS
    } else {
        INVALID_PARAMETER_HID
    })
}

pub(crate) fn hidp_max_usage_list(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    token: u64,
) -> Outcome<u32> {
    let page = page as u16;
    let Ok((_, desc)) = preparsed(context, token) else {
        return Ok(0);
    };
    let Some(kind) = report_kind(typ) else {
        return Ok(0);
    };
    Ok(desc
        .reports
        .iter()
        .filter(|r| r.kind == kind)
        .map(|r| {
            r.fields
                .iter()
                .filter(|f| button_field(f) && f.usages.iter().any(|u| page == 0 || u.page == page))
                .map(|f| f.count)
                .sum::<u32>()
        })
        .max()
        .unwrap_or(0))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_get_scaled_usage_value(
    context: &mut ServiceContext<'_>,
    typ: u32,
    page: u32,
    link: u32,
    id: u32,
    output: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let u = usage(page as u16, id as u16);
    let Some(field) = report.fields.iter().find(|f| {
        value_field(f)
            && f.usages.contains(&u)
            && (link == 0 || f.collection == Some(link as usize))
    }) else {
        return Ok(USAGE_NOT_FOUND);
    };
    let Ok(value) = report.get_value(&data, u) else {
        return Ok(USAGE_NOT_FOUND);
    };
    if !(field.logical_min..=field.logical_max).contains(&value) {
        return Ok(if field.has_null() {
            NULL_VALUE
        } else {
            VALUE_OUT_OF_RANGE
        });
    }
    // Windows reports an integer physical value. A missing physical range uses the logical range.
    let scaled = if field.physical_min == field.physical_max {
        value
    } else {
        let span = field.logical_max - field.logical_min;
        if span == 0 {
            return Ok(0xc011_0006);
        } // HIDP_STATUS_BAD_LOG_PHY_VALUES
        field.physical_min
            + (value - field.logical_min) * (field.physical_max - field.physical_min) / span
    };
    Ok(
        if context
            .memory
            .write_u32(output, scaled as i32 as u32)
            .is_ok()
        {
            SUCCESS
        } else {
            INVALID_PARAMETER_HID
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hidp_get_usages_ex(
    context: &mut ServiceContext<'_>,
    typ: u32,
    link: u32,
    output: u64,
    count: u64,
    token: u64,
    report_ptr: u64,
    length: u32,
) -> Outcome<u32> {
    let link = link as u16; // USHORT is right-justified in the Win64 argument slot.
    let (_, desc) = match preparsed(context, token) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let (report, data) = match read_report_data(context, &desc, typ, report_ptr, length) {
        Ok(data) => data,
        Err(s) => return Ok(s),
    };
    let pages = report
        .fields
        .iter()
        .filter(|f| button_field(f) && (link == 0 || f.collection == Some(link as usize)))
        .flat_map(|f| f.usages.iter().map(|u| u.page))
        .collect::<std::collections::BTreeSet<_>>();
    let mut usages = Vec::new();
    for page in pages {
        let Ok(pressed) = report.pressed_usages(&data, page) else {
            return Ok(USAGE_NOT_FOUND);
        };
        usages.extend(pressed.into_iter().filter(|u| {
            report.fields.iter().any(|f| {
                button_field(f)
                    && f.usages.contains(u)
                    && (link == 0 || f.collection == Some(link as usize))
            })
        }));
    }
    let Ok(capacity) = context.memory.read_u32(count) else {
        return Ok(INVALID_PARAMETER_HID);
    };
    if context.memory.check_write(count, 4).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let needed = usages.len() as u32;
    if capacity < needed {
        let _ = context.memory.write_u32(count, needed);
        return Ok(BUFFER_TOO_SMALL);
    }
    let bytes = usages
        .iter()
        .flat_map(|u| u.id.to_le_bytes().into_iter().chain(u.page.to_le_bytes()))
        .collect::<Vec<_>>();
    if !bytes.is_empty() && context.memory.write_bytes(output, &bytes).is_err() {
        return Ok(INVALID_PARAMETER_HID);
    }
    let _ = context.memory.write_u32(count, needed);
    Ok(SUCCESS)
}

/// Synthetic opaque collection descriptor and retained feature reports.
/// Numeric control codes are from public mingw-w64 14.0.0 hidclass.h and
/// devioctl.h. The descriptor token is valid only in this session.
#[allow(clippy::too_many_arguments)]
pub(super) fn device_io_control(
    state: &ServicesState,
    open: &OpenHid,
    memory: &mut GuestMemory,
    code: u32,
    input: u64,
    input_len: u32,
    output: u64,
    output_len: u32,
) -> Result<u32, u32> {
    let info = device_info(state, open.device)?;
    match code {
        0x000b_01a8 => {
            if input_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            if output_len < 12 {
                return Err(INSUFFICIENT_BUFFER);
            }
            let mut bytes = [0; 12];
            put32(&mut bytes, 0, 8);
            put16(&mut bytes, 6, info.vendor_id);
            put16(&mut bytes, 8, info.product_id);
            put16(&mut bytes, 10, 0x0100);
            memory.write_bytes(output, &bytes).map_err(|_| NOACCESS)?;
            Ok(12)
        }
        0x000b_0193 => {
            if input_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            if output_len < 8 {
                return Err(INSUFFICIENT_BUFFER);
            }
            let state_process_id = state.process_id;
            let mut state = state.hid.lock().expect("HID state");
            if state.preparsed.len() >= MAX_OBJECTS {
                return Err(OUT_OF_MEMORY);
            }
            let token = state.token().ok_or(OUT_OF_MEMORY)?;
            memory.write_u64(output, token).map_err(|_| NOACCESS)?;
            state
                .preparsed
                .insert((state_process_id, output), (kind(&info), false, token));
            Ok(8)
        }
        0x000b_0191 => {
            if output_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            set_report(state, open, memory, input, input_len, ReportKind::Feature)?;
            Ok(0)
        }
        0x000b_01a2 => {
            // IOCTL_HID_GET_INPUT_REPORT, function 104 METHOD_OUT_DIRECT
            if input_len != 0 || output_len == 0 {
                return Err(INVALID_PARAMETER);
            }
            if open.access & 0x8000_0000 == 0 {
                return Err(ACCESS_DENIED);
            }
            let reading = state
                .gameinput_host()
                .current_reading(DeviceFilter::Device(info.id))
                .map_err(|_| DISCONNECTED)?;
            let bytes = input_report(&info, reading)?;
            if output_len as usize != bytes.len()
                || memory.read_u8(output).map_err(|_| NOACCESS)? != bytes[0]
            {
                return Err(INVALID_PARAMETER);
            }
            memory.write_bytes(output, &bytes).map_err(|_| NOACCESS)?;
            Ok(bytes.len() as u32)
        }
        0x000b_0195 => {
            // IOCTL_HID_SET_OUTPUT_REPORT, function 101 METHOD_IN_DIRECT
            if output_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            set_report(state, open, memory, input, input_len, ReportKind::Output)?;
            Ok(0)
        }
        0x000b_0197 => {
            // IOCTL_HID_FLUSH_QUEUE, function 101 METHOD_NEITHER
            if input_len != 0 || output_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            let reading = state
                .gameinput_host()
                .current_reading(DeviceFilter::Device(info.id))
                .map_err(|_| DISCONNECTED)?;
            *open.cursor.lock().expect("HID read cursor") =
                Some(reading.map(|r| r.sequence).unwrap_or(ReadingSequence(0)));
            Ok(0)
        }
        0x000b_01a0 => {
            // IOCTL_GET_NUM_DEVICE_INPUT_BUFFERS, function 104 METHOD_BUFFERED
            if input_len != 0 || output_len < 4 {
                return Err(INVALID_PARAMETER);
            }
            let count = state
                .hid
                .lock()
                .expect("HID state")
                .input_buffers
                .get(&open.device)
                .copied()
                .unwrap_or(32);
            memory.write_u32(output, count).map_err(|_| NOACCESS)?;
            Ok(4)
        }
        0x000b_01a4 => {
            // IOCTL_SET_NUM_DEVICE_INPUT_BUFFERS, function 105 METHOD_BUFFERED
            if input_len != 4 || output_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            let count = memory.read_u32(input).map_err(|_| NOACCESS)?;
            if !(2..=512).contains(&count) {
                return Err(INVALID_PARAMETER);
            }
            let mut hid = state.hid.lock().expect("HID state");
            prune_state(&mut hid, state)?;
            hid.input_buffers.insert(open.device, count);
            Ok(0)
        }
        0x000b_0192 => {
            if open.access & 0x8000_0000 == 0 {
                return Err(ACCESS_DENIED);
            }
            if input_len != 0 {
                return Err(INVALID_PARAMETER);
            }
            if output_len == 0 {
                return Err(INSUFFICIENT_BUFFER);
            }
            let desc = descriptor(kind(&info));
            let id = memory.read_u8(output).map_err(|_| NOACCESS)?;
            let report = desc
                .report(ReportKind::Feature, id)
                .ok_or(INVALID_PARAMETER)?;
            if output_len as usize != report.windows_len() {
                return Err(INVALID_PARAMETER);
            }
            let state = state.hid.lock().expect("HID state");
            let bytes = state
                .saved
                .get(&(open.device, 2, id))
                .cloned()
                .unwrap_or_else(|| default_feature(report));
            memory.write_bytes(output, &bytes).map_err(|_| NOACCESS)?;
            Ok(bytes.len() as u32)
        }
        _ => Err(NOT_SUPPORTED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{memory::MemoryPermissions, services::MockClock};
    use xenora_gameinput::{DeviceDescriptor, GamepadState, KeyboardState, MouseState};

    fn setup() -> (Arc<ServicesState>, GuestMemory) {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        (state, memory)
    }

    #[test]
    fn reports_follow_reading_history_and_keep_unread_data_on_failure() {
        let (state, mut memory) = setup();
        let host = state.gameinput_host();
        let id = host
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Gamepad,
                0x1234,
                0x5678,
                "Pad",
            ))
            .unwrap();
        host.publish_reading(
            id,
            1,
            InputState::Gamepad(GamepadState {
                left_thumb_x: -300,
                left_trigger: 65535,
                buttons: 0x401,
                ..Default::default()
            }),
        )
        .unwrap();
        let open = OpenHid::new(id, 0xc000_0000, 3, false);
        assert_eq!(
            read_report(&state, &open, &mut memory, 0x1000, 13),
            Err(INSUFFICIENT_BUFFER)
        );
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 14), Ok(14));
        let mut bytes = [0; 14];
        memory.read_bytes(0x1000, &mut bytes).unwrap();
        assert_eq!(bytes, [1, 0xd4, 0xfe, 0, 0, 0, 0, 0, 0, 255, 0, 0, 1, 0]);
        assert_eq!(
            read_report(&state, &open, &mut memory, 0x1000, 14),
            Err(232)
        );
        host.publish_reading(id, 2, InputState::Gamepad(GamepadState::default()))
            .unwrap();
        assert_eq!(
            read_report(&state, &open, &mut memory, 0x2000, 14),
            Err(NOACCESS)
        );
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 14), Ok(14));
        assert_eq!(memory.read_u8(0x100b).unwrap(), 8);
        host.disconnect_device(id).unwrap();
        assert_eq!(
            read_report(&state, &open, &mut memory, 0x1000, 14),
            Err(DISCONNECTED)
        );
    }

    #[test]
    fn configured_queue_tail_and_flush_discard_older_unread_reports() {
        let (state, mut memory) = setup();
        let host = state.gameinput_host();
        let id = host
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Gamepad,
                1,
                2,
                "Pad",
            ))
            .unwrap();
        let open = OpenHid::new(id, 0xc000_0000, 3, false);
        host.publish_reading(id, 1, InputState::Gamepad(GamepadState::default()))
            .unwrap();
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 14), Ok(14));
        memory.write_u32(0x1000, 2).unwrap();
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_01a4, 0x1000, 4, 0, 0),
            Ok(0)
        );
        for step in 2..=5 {
            host.publish_reading(
                id,
                step,
                InputState::Gamepad(GamepadState {
                    left_thumb_x: step as i16,
                    ..Default::default()
                }),
            )
            .unwrap();
        }
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 14), Ok(14));
        assert_eq!(memory.read_u16(0x1001).unwrap(), 4);
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_0197, 0, 0, 0, 0),
            Ok(0)
        );
        assert_eq!(
            read_report(&state, &open, &mut memory, 0x1000, 14),
            Err(232)
        );
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_01a0, 0, 0, 0x1000, 4),
            Ok(4)
        );
        assert_eq!(memory.read_u32(0x1000).unwrap(), 2);
    }

    #[test]
    fn boot_keyboard_rollover_and_mouse_axes_are_serialized() {
        let (state, mut memory) = setup();
        let host = state.gameinput_host();
        let keyboard = host
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Keyboard,
                1,
                2,
                "Keys",
            ))
            .unwrap();
        let mut pressed = KeyboardState::default().with_key(0xa0);
        for key in b'A'..=b'G' {
            pressed = pressed.with_key(key);
        }
        host.publish_reading(keyboard, 1, InputState::Keyboard(pressed))
            .unwrap();
        let open = OpenHid::new(keyboard, 0x8000_0000, 3, false);
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 9), Ok(9));
        let mut bytes = [0; 9];
        memory.read_bytes(0x1000, &mut bytes).unwrap();
        assert_eq!(bytes, [0, 2, 0, 1, 1, 1, 1, 1, 1]);
        let mouse = host
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Mouse,
                3,
                4,
                "Mouse",
            ))
            .unwrap();
        host.publish_reading(
            mouse,
            2,
            InputState::Mouse(MouseState {
                x: -4,
                y: 8,
                wheel: -1,
                buttons: 0x15,
            }),
        )
        .unwrap();
        let open = OpenHid::new(mouse, 0x8000_0000, 3, false);
        assert_eq!(read_report(&state, &open, &mut memory, 0x1000, 7), Ok(7));
        let mut bytes = [0; 7];
        memory.read_bytes(0x1000, &mut bytes).unwrap();
        assert_eq!(bytes, [0, 0x15, 0xfc, 0xff, 8, 0, 0xff]);
    }

    #[test]
    fn missing_report_type_is_distinct_from_wrong_report_id() {
        let (state, mut memory) = setup();
        let id = state
            .gameinput_host()
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Mouse,
                1,
                2,
                "Mouse",
            ))
            .unwrap();
        let open = OpenHid::new(id, 0xc000_0000, 3, false);
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_0193, 0, 0, 0x1000, 8),
            Ok(8)
        );
        let mut context = ServiceContext {
            state: &state,
            memory: &mut memory,
            teb: 0,
        };
        context.memory.write_u8(0x1100, 3).unwrap();
        assert_eq!(
            hidp_set_usage_value(&mut context, 2, 1, 0, 0x30, 1, 0x1000, 0x1100, 7).unwrap(),
            REPORT_DOES_NOT_EXIST
        );
        assert_eq!(
            hidp_set_usage_value(&mut context, 0, 1, 0, 0x30, 1, 0x1000, 0x1100, 7).unwrap(),
            INCOMPATIBLE_REPORT_ID
        );
    }

    #[test]
    fn collection_ioctl_scopes_preparsed_data_and_round_trips_feature() {
        let (state, mut memory) = setup();
        let host = state.gameinput_host();
        let id = host
            .connect_device(DeviceDescriptor::new(
                xenora_gameinput::DeviceKind::Gamepad,
                0x1234,
                0x5678,
                "Pad",
            ))
            .unwrap();
        let open = OpenHid::new(id, 0xc000_0000, 3, false);
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_01a8, 0, 0, 0x1000, 12),
            Ok(12)
        );
        let mut bytes = [0; 12];
        memory.read_bytes(0x1000, &mut bytes).unwrap();
        assert_eq!(bytes, [8, 0, 0, 0, 0, 0, 0x34, 0x12, 0x78, 0x56, 0, 1]);
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_0193, 0, 0, 0x1000, 8),
            Ok(8)
        );
        let mut context = ServiceContext {
            state: &state,
            memory: &mut memory,
            teb: 0,
        };
        assert_eq!(
            hidp_get_caps(&mut context, 0x1000, 0x1100).unwrap(),
            SUCCESS
        );
        assert_eq!(context.memory.read_u16(0x1104).unwrap(), 14);
        assert_eq!(context.memory.read_u16(0x1130).unwrap(), 7);
        context.memory.write_u16(0x1200, 7).unwrap();
        assert_eq!(
            hidp_get_value_caps(&mut context, 0, 0x1300, 0x1200, 0x1000).unwrap(),
            SUCCESS
        );
        assert_eq!(context.memory.read_u16(0x1200).unwrap(), 7);
        assert_eq!(context.memory.read_u16(0x1338).unwrap(), 0x30);
        assert_eq!(
            hidp_max_usage_list(&mut context, 0, 0xabcd0000, 0x1000).unwrap(),
            16
        );
        context
            .memory
            .write_bytes(0x1800, &[1, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0])
            .unwrap();
        assert_eq!(
            hidp_get_usage_value(
                &mut context,
                0,
                0xabcd0001,
                0xabcd0000,
                0xabcd0030,
                0x1900,
                0x1000,
                0x1800,
                14
            )
            .unwrap(),
            SUCCESS
        );
        assert_eq!(context.memory.read_u32(0x1900).unwrap(), 42);
        context
            .memory
            .write_bytes(0x1800, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0])
            .unwrap();
        assert_eq!(
            hidp_get_scaled_usage_value(&mut context, 0, 1, 0, 0x39, 0x1900, 0x1000, 0x1800, 14)
                .unwrap(),
            NULL_VALUE
        );
        context.memory.write_u64(0x1000, 0).unwrap();
        assert_eq!(
            hidp_get_caps(&mut context, 0x1000, 0x1100).unwrap(),
            INVALID_PREPARSED
        );
        memory.write_bytes(0x1000, &[3, 123]).unwrap();
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_0191, 0x1000, 2, 0, 0),
            Ok(0)
        );
        memory.write_bytes(0x1000, &[3, 0]).unwrap();
        assert_eq!(
            device_io_control(&state, &open, &mut memory, 0x000b_0192, 0, 0, 0x1000, 2),
            Ok(2)
        );
        assert_eq!(memory.read_u8(0x1001).unwrap(), 123);
        let no_read = OpenHid::new(id, 0x4000_0000, 3, false);
        assert_eq!(
            device_io_control(&state, &no_read, &mut memory, 0x000b_0192, 0, 0, 0x1000, 2),
            Err(ACCESS_DENIED)
        );
    }
}
