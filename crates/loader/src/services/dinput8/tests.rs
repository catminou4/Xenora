// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::memory::MemoryPermissions;
use crate::services::MockClock;
use xenora_gameinput::{DeviceDescriptor, GamepadState};

fn guest_memory() -> GuestMemory {
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x4000, MemoryPermissions::READ_WRITE)
        .unwrap();
    memory
}
fn pad_identity() -> Identity {
    Identity {
        kind: DeviceKind::Gamepad,
        id: Some(DeviceId(1)),
        guid: 0,
        name: "Test pad".into(),
        product_name: "Test pad".into(),
        vendor: 1,
        product: 2,
    }
}
fn args(rdx: u64, r8: u64, r9: u64) -> Win64Args {
    Win64Args {
        rcx: 0,
        rdx,
        r8,
        r9,
        rsp: 0x3000,
    }
}
#[test]
fn custom_format_and_per_axis_properties_validate_before_mutation() {
    let mut memory = guest_memory();
    let mut pad = Device::new(pad_identity());
    // Original Win64 DIDATAFORMAT with three noncontiguous objects. GUID
    // null means match by DIDFT type and instance only.
    for (offset, value) in [(0, 32), (4, 24), (8, 1), (12, 32), (16, 3)] {
        memory.write_u32(0x1000 + offset, value).unwrap();
    }
    memory.write_u64(0x1018, 0x1100).unwrap();
    for (i, (offset, t)) in [(12, 2), (4, 0x102), (31, 4)].into_iter().enumerate() {
        let entry = 0x1100 + i as u64 * 24;
        memory.write_u32(entry + 8, offset).unwrap();
        memory.write_u32(entry + 12, t).unwrap();
    }
    assert_eq!(format(&mut pad, &memory, 0x1000), 0);
    assert_eq!(
        pad.mappings.iter().map(|x| x.offset).collect::<Vec<_>>(),
        [12, 4, 31]
    );
    // Range property by offset: X only, Y retains its default range.
    for (offset, value) in [
        (0, 24),
        (4, 16),
        (8, 12),
        (12, 1),
        (16, (-1000i32) as u32),
        (20, 1000),
    ] {
        memory.write_u32(0x1200 + offset, value).unwrap();
    }
    assert_eq!(
        property(&mut pad, &mut memory, &args(4, 0x1200, 0), true),
        0
    );
    let sample = InputState::Gamepad(GamepadState {
        left_thumb_x: 32767,
        left_thumb_y: -32768,
        ..Default::default()
    });
    assert_eq!(pad.value(pad.mappings[0].control, Some(sample)), 1000);
    assert_eq!(pad.value(pad.mappings[1].control, Some(sample)), 65535);
    memory.write_u32(0x1200 + 20, (-1001i32) as u32).unwrap();
    assert_eq!(
        property(&mut pad, &mut memory, &args(4, 0x1200, 0), true),
        INVALID
    );
    assert_eq!(pad.value(pad.mappings[0].control, Some(sample)), 1000);
    // Duplicate offset is rejected without altering the accepted format.
    memory.write_u32(0x1100 + 24 + 8, 12).unwrap();
    assert_eq!(format(&mut pad, &memory, 0x1000), INVALID);
    assert_eq!(pad.mappings[1].offset, 4);
    memory.write_u32(0x1100 + 24 + 8, 4).unwrap();
    memory.write_u32(0x100c, 31).unwrap();
    assert_eq!(format(&mut pad, &memory, 0x1000), INVALID);
    memory.write_u32(0x100c, 32).unwrap();
    memory.write_u32(0x1108, 13).unwrap();
    assert_eq!(format(&mut pad, &memory, 0x1000), INVALID);
    assert_eq!(pad.mappings[0].offset, 12);
}
#[test]
fn reading_history_preserves_boundaries_and_peek() {
    let state = ServicesState::new(Arc::new(MockClock::new(0)));
    let id = state
        .gameinput_host()
        .connect_device(DeviceDescriptor::new(DeviceKind::Gamepad, 1, 2, "Test pad"))
        .unwrap();
    let mut identity = pad_identity();
    identity.id = Some(id);
    let mut pad = Device::new(identity);
    pad.capacity = 2;
    pad.mappings = vec![Mapping {
        control: Control {
            kind: 4,
            instance: 0,
            guid: BUTTON,
            offset: 48,
        },
        offset: 3,
    }];
    pad.values = vec![0];
    pad.raw_values = vec![0];
    let mut sequences = vec![];
    for i in 1..=3 {
        let sequence = state
            .gameinput_host()
            .publish_reading(
                id,
                i * 1000,
                InputState::Gamepad(GamepadState {
                    buttons: (i % 2) as u32,
                    ..Default::default()
                }),
            )
            .unwrap();
        sequences.push(sequence.0 as u32);
    }
    pad.refresh(&state);
    assert_eq!(pad.events.len(), 2);
    assert!(pad.overflow);
    let mut memory = guest_memory();
    memory.write_u64(0x3028, 1).unwrap();
    memory.write_u32(0x1600, 0).unwrap();
    assert_eq!(get_data(&mut pad, &mut memory, &args(24, 0, 0x1600)), 1);
    assert_eq!(memory.read_u32(0x1600).unwrap(), 2);
    assert_eq!(pad.events.len(), 2);
    memory.write_u32(0x1600, 10).unwrap();
    let a = args(24, 0x1500, 0x1600);
    assert_eq!(get_data(&mut pad, &mut memory, &a), 1);
    assert_eq!(memory.read_u32(0x1600).unwrap(), 2);
    assert_eq!(memory.read_u32(0x1500).unwrap(), 3);
    assert_eq!(memory.read_u32(0x1504).unwrap(), 0);
    assert_eq!(memory.read_u32(0x1508).unwrap(), 2);
    assert_eq!(memory.read_u32(0x150c).unwrap(), sequences[1]);
    assert_eq!(memory.read_u32(0x1518 + 4).unwrap(), 128);
    assert_eq!(pad.events.len(), 2);
    memory.write_u64(0x3028, 0).unwrap();
    assert_eq!(get_data(&mut pad, &mut memory, &a), 1);
    assert!(pad.events.is_empty());
    assert!(!pad.overflow);
}

#[test]
fn enumeration_records_follow_documented_a_and_w_layouts() {
    let pad = pad_identity();
    let ansi = pad.record(false);
    let wide = pad.record(true);
    assert_eq!(ansi.len(), 580);
    assert_eq!(wide.len(), 1100);
    assert_eq!(&ansi[..4], &580u32.to_le_bytes());
    assert_eq!(&wide[..4], &1100u32.to_le_bytes());
    assert_eq!(&ansi[40..49], b"Test pad\0");
    assert_eq!(&wide[40..46], &[b'T', 0, b'e', 0, b's', 0]);
    assert_eq!(&ansi[576..580], &[1, 0, 5, 0]);
    assert_eq!(&wide[1096..1100], &[1, 0, 5, 0]);
    let object = controls(DeviceKind::Gamepad)[0];
    let ansi = object.record(false);
    let wide = object.record(true);
    assert_eq!(ansi.len(), 316);
    assert_eq!(wide.len(), 576);
    assert_eq!(&ansi[20..24], &0u32.to_le_bytes());
    assert_eq!(&ansi[24..28], &2u32.to_le_bytes());
    assert_eq!(
        &ansi[4..20],
        &[
            0xe0, 0x02, 0x6d, 0xa3, 0xf3, 0xc9, 0xcf, 0x11, 0xbf, 0xc7, 0x44, 0x45, 0x53, 0x54, 0,
            0
        ]
    );
}

#[test]
fn old_pad_remains_lost_after_disconnection_and_new_connection() {
    let state = ServicesState::new(Arc::new(MockClock::new(0)));
    let descriptor = DeviceDescriptor::new(DeviceKind::Gamepad, 1, 2, "Test pad");
    let old = state
        .gameinput_host()
        .connect_device(descriptor.clone())
        .unwrap();
    let mut pad = Device::new(
        identities(&state)
            .into_iter()
            .find(|d| d.id == Some(old))
            .unwrap(),
    );
    pad.size = 4;
    pad.cooperative = 10;
    state.dinput8.lock().unwrap().objects.insert(
        0x1200,
        Object {
            wide: false,
            references: 1,
            kind: Kind::Device(pad),
        },
    );
    let mut memory = guest_memory();
    state.dinput8.lock().unwrap().objects.insert(
        0x1300,
        Object {
            wide: false,
            references: 1,
            kind: Kind::Input,
        },
    );
    let old_guid = identities(&state)
        .into_iter()
        .find(|d| d.id == Some(old))
        .unwrap()
        .guid;
    memory.write_bytes(0x1400, &guid(old_guid)).unwrap();
    let status = Win64Args {
        rcx: 0x1300,
        rdx: 0x1400,
        r8: 0,
        r9: 0,
        rsp: 0x3000,
    };
    assert_eq!(method(&state, 0, 5, &status, &mut memory), 0);
    assert_eq!(
        method(&state, 0, 5, &Win64Args { rdx: 0, ..status }, &mut memory),
        INVALID
    );
    let a = Win64Args {
        rcx: 0x1200,
        rdx: 0,
        r8: 0,
        r9: 0,
        rsp: 0x3000,
    };
    assert_eq!(method(&state, 1, 7, &a, &mut memory), 0);
    assert_eq!(method(&state, 1, 25, &a, &mut memory), 0);
    state.gameinput_host().disconnect_device(old).unwrap();
    assert_eq!(method(&state, 0, 5, &status, &mut memory), 1);
    assert_eq!(
        method(
            &state,
            0,
            3,
            &Win64Args {
                r8: 0x1500,
                ..status
            },
            &mut memory
        ),
        DEVICE_NOT_REGISTERED
    );
    assert_eq!(method(&state, 1, 25, &a, &mut memory), INPUT_LOST);
    assert_eq!(method(&state, 1, 25, &a, &mut memory), INPUT_LOST);
    let new = state.gameinput_host().connect_device(descriptor).unwrap();
    assert_ne!(old, new);
    assert_eq!(method(&state, 1, 7, &a, &mut memory), INPUT_LOST);
    assert_eq!(method(&state, 1, 25, &a, &mut memory), INPUT_LOST);
    let mut shared = state.dinput8.lock().unwrap();
    let Kind::Device(pad) = &mut shared.objects.get_mut(&0x1200).unwrap().kind else {
        panic!("device")
    };
    assert!(!pad.acquired);
    assert!(pad.lost);
}

#[test]
fn friendly_names_are_per_instance_and_visible_through_a_and_w() {
    let state = ServicesState::new(Arc::new(MockClock::new(0)));
    let identity = identities(&state)
        .into_iter()
        .find(|d| d.kind == DeviceKind::Keyboard)
        .unwrap();
    {
        let mut shared = state.dinput8.lock().unwrap();
        for (address, wide) in [(0x1200, false), (0x1300, true)] {
            shared.objects.insert(
                address,
                Object {
                    wide,
                    references: 1,
                    kind: Kind::Device(Device::new(identity.clone())),
                },
            );
        }
        shared.objects.insert(
            0x1400,
            Object {
                wide: false,
                references: 1,
                kind: Kind::Input,
            },
        );
    }
    let mut memory = guest_memory();
    let property_address = 0x1800;
    for (offset, value) in [(0, 536), (4, 16), (8, 0), (12, 0)] {
        memory.write_u32(property_address + offset, value).unwrap();
    }
    let mut a = Win64Args {
        rcx: 0x1200,
        rdx: 13,
        r8: property_address,
        r9: 0,
        rsp: 0x3000,
    };
    for (property, label) in [(13, "Keyboard One"), (14, "Keyboard Product")] {
        a.rdx = property;
        let mut payload = [0; 520];
        name(&mut payload, label, true);
        memory.write_bytes(property_address + 16, &payload).unwrap();
        assert_eq!(method(&state, 1, 6, &a, &mut memory), 0);
    }
    a.rcx = 0x1300;
    a.rdx = 13;
    assert_eq!(method(&state, 1, 5, &a, &mut memory), 0);
    assert_eq!(
        read_name(&memory, property_address + 16, true).as_deref(),
        Some("Keyboard One")
    );
    a.rdx = 14;
    assert_eq!(method(&state, 1, 5, &a, &mut memory), 0);
    assert_eq!(
        read_name(&memory, property_address + 16, true).as_deref(),
        Some("Keyboard Product")
    );
    // Invalid non-ASCII input cannot replace the previously stored label.
    memory
        .write_bytes(property_address + 16, &[0xe9, 0, 0, 0])
        .unwrap();
    assert_eq!(method(&state, 1, 6, &a, &mut memory), INVALID);
    assert_eq!(method(&state, 1, 5, &a, &mut memory), 0);
    assert_eq!(
        read_name(&memory, property_address + 16, true).as_deref(),
        Some("Keyboard Product")
    );
    // The native A and W record offsets agree with DIPROPSTRING retrieval.
    for (object, size, product_offset, wide) in
        [(0x1200, 580, 300, false), (0x1300, 1100, 560, true)]
    {
        memory.write_u32(0x2000, size).unwrap();
        let a = Win64Args {
            rcx: object,
            rdx: 0x2000,
            r8: 0,
            r9: 0,
            rsp: 0x3000,
        };
        assert_eq!(method(&state, 1, 15, &a, &mut memory), 0);
        assert_eq!(
            read_name(&memory, 0x2028, wide).as_deref(),
            Some("Keyboard One")
        );
        assert_eq!(
            read_name(&memory, 0x2000 + product_offset, wide).as_deref(),
            Some("Keyboard Product")
        );
    }
    {
        let shared = state.dinput8.lock().unwrap();
        let current = shared
            .identities(&state)
            .into_iter()
            .find(|d| d.kind == DeviceKind::Keyboard)
            .unwrap();
        assert_eq!(current.name, "Keyboard One");
        assert_eq!(current.product_name, "Keyboard Product");
        assert_ne!(current.guid, SYS_MOUSE);
    }
    // FindDevice sees the new instance name and preserves the device GUID.
    memory.write_bytes(0x2200, &guid(SYS_KEYBOARD)).unwrap();
    memory.write_bytes(0x2250, b"Keyboard One\0").unwrap();
    let find = Win64Args {
        rcx: 0x1400,
        rdx: 0x2200,
        r8: 0x2250,
        r9: 0x2300,
        rsp: 0x3000,
    };
    assert_eq!(method(&state, 0, 8, &find, &mut memory), 0);
    assert_eq!(read_guid(&memory, 0x2300), Some(guid(SYS_KEYBOARD)));
}
