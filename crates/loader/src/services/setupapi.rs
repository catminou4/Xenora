// SPDX-License-Identifier: GPL-3.0-or-later

//! SetupAPI enumeration of the session's synthetic HID interfaces.

use super::hid::{HID_GUID, connected_devices, device_path};
use crate::{ExitReason, runtime::ServiceContext};
use xenora_gameinput::DeviceInfo;

const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const INSUFFICIENT_BUFFER: u32 = 122;
const NO_MORE_ITEMS: u32 = 259;
const NOACCESS: u32 = 998;
const OUT_OF_MEMORY: u32 = 8;
const MAX_SETS: usize = 128;
const DATA_SIZE: usize = 32;
const HID_CLASS_GUID: [u8; 16] = [
    0xa0, 0x17, 0x5a, 0x74, 0xd3, 0x74, 0xd0, 0x11, 0xb6, 0xfe, 0, 0xa0, 0xc9, 0x0f, 0x57, 0xda,
];
const DETAIL_SIZE: u32 = 8;
const PRESENT: u32 = 2;
const ALL_CLASSES: u32 = 4;
const DEVICE_INTERFACE: u32 = 0x10;

type Outcome<T> = Result<T, ExitReason>;

pub(super) struct SetupSet {
    interfaces: bool,
    devices: Vec<SetupDevice>,
}

struct SetupDevice {
    info: DeviceInfo,
    token: u64,
}

fn guid(context: &ServiceContext<'_>, pointer: u64) -> Result<[u8; 16], u32> {
    let mut guid = [0; 16];
    context
        .memory
        .read_bytes(pointer, &mut guid)
        .map_err(|_| NOACCESS)?;
    Ok(guid)
}

fn fail(context: &ServiceContext<'_>, code: u32) -> Outcome<bool> {
    context.state.fail(context.teb, code, false)
}

pub(crate) fn setup_get_class_devs(
    context: &mut ServiceContext<'_>,
    class: u64,
    enumerator: u64,
    _parent: u64,
    flags: u32,
) -> Outcome<u64> {
    let result = (|| {
        if enumerator != 0 || flags & !(PRESENT | ALL_CLASSES | DEVICE_INTERFACE) != 0 {
            return Err(INVALID_PARAMETER);
        }
        if class == 0 && flags & ALL_CLASSES == 0 {
            return Err(INVALID_PARAMETER);
        }
        let interfaces = flags & DEVICE_INTERFACE != 0;
        let expected_class = if interfaces { HID_GUID } else { HID_CLASS_GUID };
        let devices = if class == 0 || guid(context, class)? == expected_class {
            connected_devices(context.state)?
        } else {
            Vec::new()
        };
        let mut state = context.state.hid.lock().expect("HID state");
        if state.setup_sets.len() >= MAX_SETS {
            return Err(OUT_OF_MEMORY);
        }
        let token = state.token().ok_or(OUT_OF_MEMORY)?;
        let devices = devices
            .into_iter()
            .map(|info| {
                Ok(SetupDevice {
                    info,
                    token: state.token().ok_or(OUT_OF_MEMORY)?,
                })
            })
            .collect::<Result<Vec<_>, u32>>()?;
        state.setup_sets.insert(
            token,
            SetupSet {
                interfaces,
                devices,
            },
        );
        Ok(token)
    })();
    match result {
        Ok(token) => Ok(token),
        Err(code) => context.state.fail(context.teb, code, u64::MAX),
    }
}

pub(crate) fn setup_destroy_list(context: &mut ServiceContext<'_>, set: u64) -> Outcome<bool> {
    let removed = context
        .state
        .hid
        .lock()
        .expect("HID state")
        .setup_sets
        .remove(&set);
    if removed.is_some() {
        Ok(true)
    } else {
        fail(context, INVALID_HANDLE)
    }
}

fn info_record(device: &SetupDevice, interface: bool) -> [u8; DATA_SIZE] {
    let mut bytes = [0; DATA_SIZE];
    bytes[..4].copy_from_slice(&(DATA_SIZE as u32).to_le_bytes());
    bytes[4..20].copy_from_slice(if interface {
        &HID_GUID
    } else {
        &HID_CLASS_GUID
    });
    bytes[20..24].copy_from_slice(
        &(if interface {
            1
        } else {
            device.info.id.0 as u32
        })
        .to_le_bytes(),
    );
    bytes[24..32].copy_from_slice(&device.token.to_le_bytes());
    bytes
}

fn read_record(context: &ServiceContext<'_>, pointer: u64, interface: bool) -> Result<u64, u32> {
    let mut record = [0; DATA_SIZE];
    context
        .memory
        .read_bytes(pointer, &mut record)
        .map_err(|_| NOACCESS)?;
    if u32::from_le_bytes(record[..4].try_into().unwrap()) != DATA_SIZE as u32
        || record[4..20] != if interface { HID_GUID } else { HID_CLASS_GUID }
    {
        return Err(INVALID_PARAMETER);
    }
    Ok(u64::from_le_bytes(record[24..].try_into().unwrap()))
}

fn check_record(context: &ServiceContext<'_>, pointer: u64) -> Result<(), u32> {
    if context.memory.read_u32(pointer).map_err(|_| NOACCESS)? != DATA_SIZE as u32 {
        return Err(INVALID_PARAMETER);
    }
    context
        .memory
        .check_write(pointer, DATA_SIZE)
        .map_err(|_| NOACCESS)
}

pub(crate) fn setup_enum_device_info(
    context: &mut ServiceContext<'_>,
    set: u64,
    index: u32,
    output: u64,
) -> Outcome<bool> {
    let result = (|| {
        let state = context.state.hid.lock().expect("HID state");
        let info = state
            .setup_sets
            .get(&set)
            .ok_or(INVALID_HANDLE)?
            .devices
            .get(index as usize)
            .ok_or(NO_MORE_ITEMS)?;
        check_record(context, output)?;
        context
            .memory
            .write_bytes(output, &info_record(info, false))
            .map_err(|_| NOACCESS)
    })();
    match result {
        Ok(()) => Ok(true),
        Err(code) => fail(context, code),
    }
}

pub(crate) fn setup_enum_interfaces(
    context: &mut ServiceContext<'_>,
    set: u64,
    device: u64,
    class: u64,
    index: u32,
    output: u64,
) -> Outcome<bool> {
    let result = (|| {
        let class = guid(context, class)?;
        let state = context.state.hid.lock().expect("HID state");
        let set = state.setup_sets.get(&set).ok_or(INVALID_HANDLE)?;
        if class != HID_GUID || !set.interfaces {
            return Err(NO_MORE_ITEMS);
        }
        let info = if device == 0 {
            set.devices.get(index as usize)
        } else {
            let id = read_record(context, device, false)?;
            if index != 0 {
                return Err(NO_MORE_ITEMS);
            }
            set.devices.iter().find(|entry| entry.token == id)
        }
        .ok_or(NO_MORE_ITEMS)?;
        check_record(context, output)?;
        context
            .memory
            .write_bytes(output, &info_record(info, true))
            .map_err(|_| NOACCESS)
    })();
    match result {
        Ok(()) => Ok(true),
        Err(code) => fail(context, code),
    }
}

#[allow(clippy::too_many_arguments)]
fn detail(
    context: &mut ServiceContext<'_>,
    set: u64,
    interface: u64,
    output: u64,
    count: u32,
    required: u64,
    device: u64,
    wide: bool,
) -> Outcome<bool> {
    let result = (|| {
        let id = read_record(context, interface, true)?;
        let state = context.state.hid.lock().expect("HID state");
        let info = state
            .setup_sets
            .get(&set)
            .ok_or(INVALID_HANDLE)?
            .devices
            .iter()
            .find(|entry| entry.token == id)
            .ok_or(INVALID_PARAMETER)?;
        let path = device_path(&info.info);
        let encoded = if wide {
            path.encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            path.bytes().chain(Some(0)).collect::<Vec<_>>()
        };
        let needed = 4 + encoded.len();
        if required != 0 {
            context
                .memory
                .check_write(required, 4)
                .map_err(|_| NOACCESS)?;
        }
        if device != 0 {
            check_record(context, device)?;
        }
        if output == 0 && count != 0 {
            return Err(INVALID_PARAMETER);
        }
        if output != 0 && context.memory.read_u32(output).map_err(|_| NOACCESS)? != DETAIL_SIZE {
            return Err(INVALID_PARAMETER);
        }
        if output == 0 || (count as usize) < needed {
            if required != 0 {
                context
                    .memory
                    .write_u32(required, needed as u32)
                    .map_err(|_| NOACCESS)?;
            }
            if device != 0 {
                context
                    .memory
                    .write_bytes(device, &info_record(info, false))
                    .map_err(|_| NOACCESS)?;
            }
            return Err(INSUFFICIENT_BUFFER);
        }
        context
            .memory
            .check_write(output, needed)
            .map_err(|_| NOACCESS)?;
        let mut bytes = DETAIL_SIZE.to_le_bytes().to_vec();
        bytes.extend_from_slice(&encoded);
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)?;
        if required != 0 {
            context
                .memory
                .write_u32(required, needed as u32)
                .map_err(|_| NOACCESS)?;
        }
        if device != 0 {
            context
                .memory
                .write_bytes(device, &info_record(info, false))
                .map_err(|_| NOACCESS)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(true),
        Err(code) => fail(context, code),
    }
}

pub(crate) fn setup_get_detail_a(
    context: &mut ServiceContext<'_>,
    set: u64,
    interface: u64,
    output: u64,
    count: u32,
    required: u64,
    device: u64,
) -> Outcome<bool> {
    detail(
        context, set, interface, output, count, required, device, false,
    )
}

pub(crate) fn setup_get_detail_w(
    context: &mut ServiceContext<'_>,
    set: u64,
    interface: u64,
    output: u64,
    count: u32,
    required: u64,
    device: u64,
) -> Outcome<bool> {
    detail(
        context, set, interface, output, count, required, device, true,
    )
}

#[allow(clippy::too_many_arguments)]
fn property(
    context: &mut ServiceContext<'_>,
    set: u64,
    device: u64,
    property: u32,
    typ: u64,
    output: u64,
    count: u32,
    required: u64,
    wide: bool,
) -> Outcome<bool> {
    let result = (|| {
        let id = read_record(context, device, false)?;
        let state = context.state.hid.lock().expect("HID state");
        let info = state
            .setup_sets
            .get(&set)
            .ok_or(INVALID_HANDLE)?
            .devices
            .iter()
            .find(|entry| entry.token == id)
            .ok_or(INVALID_PARAMETER)?;
        // Registry property codes and types from SetupDiGetDeviceRegistryProperty.
        let (registry_type, text) = match property {
            0 | 12 => (1u32, info.info.name.clone()),
            1 => (
                7,
                format!(
                    "HID\\VID_{:04X}&PID_{:04X}\0",
                    info.info.vendor_id, info.info.product_id
                ),
            ),
            7 => (1, "HIDClass".to_owned()),
            8 => (1, "{745A17A0-74D3-11D0-B6FE-00A0C90F57DA}".to_owned()),
            11 => (1, "Xenora".to_owned()),
            _ => return Err(13), // ERROR_INVALID_DATA: no synthetic property.
        };
        let bytes = if wide {
            text.encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            text.bytes().chain(Some(0)).collect::<Vec<_>>()
        };
        if required != 0 {
            context
                .memory
                .check_write(required, 4)
                .map_err(|_| NOACCESS)?;
        }
        if typ != 0 {
            context.memory.check_write(typ, 4).map_err(|_| NOACCESS)?;
        }
        if output == 0 && count != 0 {
            return Err(INVALID_PARAMETER);
        }
        if output != 0 && count as usize >= bytes.len() {
            context
                .memory
                .check_write(output, bytes.len())
                .map_err(|_| NOACCESS)?;
        }
        if required != 0 {
            context
                .memory
                .write_u32(required, bytes.len() as u32)
                .map_err(|_| NOACCESS)?;
        }
        if typ != 0 {
            context
                .memory
                .write_u32(typ, registry_type)
                .map_err(|_| NOACCESS)?;
        }
        if output == 0 || (count as usize) < bytes.len() {
            return Err(INSUFFICIENT_BUFFER);
        }
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(|_| NOACCESS)
    })();
    match result {
        Ok(()) => Ok(true),
        Err(code) => fail(context, code),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_get_property_a(
    context: &mut ServiceContext<'_>,
    set: u64,
    device: u64,
    key: u32,
    typ: u64,
    output: u64,
    count: u32,
    required: u64,
) -> Outcome<bool> {
    property(
        context, set, device, key, typ, output, count, required, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_get_property_w(
    context: &mut ServiceContext<'_>,
    set: u64,
    device: u64,
    key: u32,
    typ: u64,
    output: u64,
    count: u32,
    required: u64,
) -> Outcome<bool> {
    property(
        context, set, device, key, typ, output, count, required, true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        memory::{GuestMemory, MemoryPermissions},
        services::{MockClock, ServicesState},
    };
    use std::sync::Arc;
    use xenora_gameinput::{DeviceDescriptor, DeviceKind};

    #[test]
    fn setup_interface_probe_bounds_and_registry_properties() {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        let device = state
            .gameinput_host()
            .connect_device(DeviceDescriptor::new(
                DeviceKind::Gamepad,
                0x1234,
                0x5678,
                "Synthetic Pad",
            ))
            .unwrap();
        memory.write_bytes(0x1000, &HID_GUID).unwrap();
        let mut context = ServiceContext {
            state: &state,
            memory: &mut memory,
            teb: 0,
        };
        let set = setup_get_class_devs(&mut context, 0x1000, 0, 0, 0x12).unwrap();
        assert_ne!(set, u64::MAX);
        let other = setup_get_class_devs(&mut context, 0x1000, 0, 0, 0x12).unwrap();
        assert_ne!(set, other);
        context.memory.write_u32(0x1100, 32).unwrap();
        assert!(setup_enum_interfaces(&mut context, set, 0, 0x1000, 0, 0x1100).unwrap());
        assert_eq!(context.memory.read_u32(0x1114).unwrap(), 1);
        assert!(!setup_enum_interfaces(&mut context, set, 0, 0x1000, 1, 0x1100).unwrap());
        assert_eq!(state.last_error(0), NO_MORE_ITEMS);
        context.memory.write_u32(0x1300, 32).unwrap();
        assert!(!setup_get_detail_w(&mut context, set, 0x1100, 0, 0, 0x1200, 0x1300).unwrap());
        assert_eq!(state.last_error(0), INSUFFICIENT_BUFFER);
        let expected = format!(
            r"\\?\hid#vid_1234&pid_5678#xenora_{:016x}#{{4d1e55b2-f16f-11cf-88cb-001111000030}}",
            device.0
        );
        let required = context.memory.read_u32(0x1200).unwrap();
        assert!(!setup_get_detail_w(&mut context, other, 0x1100, 0, 0, 0x1200, 0).unwrap());
        assert_eq!(state.last_error(0), INVALID_PARAMETER);
        assert!(setup_destroy_list(&mut context, other).unwrap());
        assert_eq!(required, 4 + 2 * (expected.len() as u32 + 1));
        context.memory.write_u32(0x1400, 8).unwrap();
        assert!(
            setup_get_detail_w(&mut context, set, 0x1100, 0x1400, required, 0x1200, 0x1300)
                .unwrap()
        );
        let actual = (0..expected.len())
            .map(|i| context.memory.read_u16(0x1404 + i as u64 * 2).unwrap() as u8)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected.as_bytes());
        assert_eq!(
            context
                .memory
                .read_u16(0x1404 + 2 * expected.len() as u64)
                .unwrap(),
            0
        );
        assert!(
            setup_get_property_a(&mut context, set, 0x1300, 1, 0x1204, 0x1500, 64, 0x1208).unwrap()
        );
        assert_eq!(context.memory.read_u32(0x1204).unwrap(), 7);
        let hardware_id = b"HID\\VID_1234&PID_5678\0\0";
        let mut actual = vec![0; hardware_id.len()];
        context.memory.read_bytes(0x1500, &mut actual).unwrap();
        assert_eq!(actual, hardware_id);
        assert!(setup_destroy_list(&mut context, set).unwrap());
        assert!(!setup_destroy_list(&mut context, set).unwrap());
    }
}
