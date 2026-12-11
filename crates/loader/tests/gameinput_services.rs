// SPDX-License-Identifier: GPL-3.0-or-later

//! Direct service-level conformance for the bounded GameInput v0 bridge.

use std::sync::Arc;
use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{
    MockClock, ServicesState, XInputControllerState, register_standard_services,
};

const PRIVATE: &str = "xenora_gameinput_v0.dll";
const PUBLIC: &str = "gameinput.dll";
const OUT: u64 = 0x20_0000;
const KIND_KEYBOARD: u64 = 0x10;
const KIND_MOUSE: u64 = 0x20;
const KIND_GAMEPAD: u64 = 0x40000;
const E_POINTER: u64 = 0x8000_4003;
const E_NOINTERFACE: u64 = 0x8000_4002;
const READING_NOT_FOUND: u64 = 0x838a_0003;

struct Harness {
    registry: ImportRegistry,
    state: Arc<ServicesState>,
    clock: Arc<MockClock>,
    cpu: CpuState,
    memory: GuestMemory,
}

fn harness() -> Harness {
    let mut registry = ImportRegistry::new();
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock.clone()));
    register_standard_services(&mut registry, Arc::clone(&state));
    let mut memory = GuestMemory::new();
    memory
        .map_region(OUT, 0x20000, MemoryPermissions::READ_WRITE)
        .expect("map output");
    memory
        .map_region(0x7000, 0x2000, MemoryPermissions::READ_WRITE)
        .expect("map stack");
    Harness {
        registry,
        state,
        clock,
        cpu: CpuState::new(0x1000, 0x8000),
        memory,
    }
}

fn invoke(h: &mut Harness, module: &str, symbol: &str, args: [u64; 4]) -> u64 {
    let desc = h
        .registry
        .binding(module, symbol)
        .unwrap_or_else(|| panic!("{module}!{symbol} not registered"));
    let args = Win64Args {
        rcx: args[0],
        rdx: args[1],
        r8: args[2],
        r9: args[3],
        rsp: 0x8000,
    };
    (desc.handler)(&args, &mut h.cpu, &mut h.memory)
        .unwrap_or_else(|reason| panic!("{module}!{symbol} failed: {reason:?}"))
}

fn input(h: &mut Harness, symbol: &str, args: [u64; 4]) -> u64 {
    invoke(h, PRIVATE, symbol, args)
}

fn read<const N: usize>(h: &Harness, address: u64) -> [u8; N] {
    let mut bytes = [0; N];
    h.memory.read_bytes(address, &mut bytes).expect("read");
    bytes
}

fn u64_at(h: &Harness, address: u64) -> u64 {
    h.memory.read_u64(address).expect("u64")
}

fn create(h: &mut Harness) -> u64 {
    h.memory.write_u64(OUT, 0).expect("clear output");
    assert_eq!(invoke(h, PUBLIC, "GameInputCreate", [OUT, 0, 0, 0]), 0);
    u64_at(h, OUT)
}

fn seed_inputs(h: &Harness) {
    assert!(h.state.set_xinput_controller(
        0,
        Some(XInputControllerState {
            buttons: 0x1000 | 0x0001,
            left_trigger: 255,
            right_trigger: 128,
            left_x: 32767,
            left_y: -32768,
            right_x: 16384,
            right_y: -16384,
        }),
    ));
    assert!(h.state.publish_gameinput_keyboard_state([0, 2, 0, 0], 100));
    assert!(h.state.publish_gameinput_mouse_state(12, -7, 3, 1 | 4, 200));
}

#[test]
fn gamepad_keyboard_and_mouse_readings_reach_the_guest_abi() {
    let mut h = harness();
    seed_inputs(&h);
    let root = create(&mut h);

    h.memory.write_u64(OUT, 0).expect("clear");
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, 0, OUT]
        ),
        0
    );
    let reading = u64_at(&h, OUT);
    assert_ne!(reading, 0);
    assert_eq!(
        input(&mut h, "ReadingGetInputKind", [reading, 0, 0, 0]) as u32,
        0x40000
    );
    assert_eq!(
        input(
            &mut h,
            "ReadingGetGamepadState",
            [reading, OUT + 0x100, 0, 0]
        ),
        1
    );
    let state = read::<28>(&h, OUT + 0x100);
    let buttons = u32::from_le_bytes(state[0..4].try_into().unwrap());
    assert_eq!(buttons & 0x4, 0x4, "XInput A reaches GameInput A");
    assert_eq!(
        buttons & 0x40,
        0x40,
        "XInput d-pad up reaches GameInput d-pad up"
    );
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(state[4..8].try_into().unwrap())),
        1.0
    );
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(state[12..16].try_into().unwrap())),
        1.0
    );
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(state[16..20].try_into().unwrap())),
        -1.0
    );

    h.memory.write_u64(OUT, 0).expect("clear");
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_KEYBOARD, 0, OUT]
        ),
        0
    );
    let keyboard_reading = u64_at(&h, OUT);
    assert_eq!(
        input(&mut h, "ReadingGetKeyCount", [keyboard_reading, 0, 0, 0]),
        1
    );
    assert_eq!(
        input(
            &mut h,
            "ReadingGetKeyState",
            [keyboard_reading, 1, OUT + 0x120, 0]
        ),
        1
    );
    let key = read::<12>(&h, OUT + 0x120);
    assert_eq!(u32::from_le_bytes(key[0..4].try_into().unwrap()), 65);
    assert_eq!(key[8], 65);

    assert!(h.state.publish_gameinput_keyboard_state([0, 6, 0, 0], 150));
    h.memory.write_u64(OUT, 0).expect("clear keyboard reading");
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_KEYBOARD, 0, OUT]
        ),
        0
    );
    let two_key_reading = u64_at(&h, OUT);
    assert_eq!(
        input(&mut h, "ReadingGetKeyCount", [two_key_reading, 0, 0, 0]),
        2
    );
    assert_eq!(
        input(
            &mut h,
            "ReadingGetKeyState",
            [two_key_reading, 1, OUT + 0x120, 0]
        ),
        1,
        "a short key buffer receives a bounded prefix rather than a memory error"
    );
    let key = read::<12>(&h, OUT + 0x120);
    assert_eq!(key[8], 65);

    h.memory.write_u64(OUT, 0).expect("clear");
    assert_eq!(
        input(&mut h, "InputGetCurrentReading", [root, KIND_MOUSE, 0, OUT]),
        0
    );
    let mouse_reading = u64_at(&h, OUT);
    assert_eq!(
        input(
            &mut h,
            "ReadingGetMouseState",
            [mouse_reading, OUT + 0x140, 0, 0]
        ),
        1
    );
    let mouse = read::<40>(&h, OUT + 0x140);
    assert_eq!(u32::from_le_bytes(mouse[0..4].try_into().unwrap()), 1 | 4);
    assert_eq!(i64::from_le_bytes(mouse[8..16].try_into().unwrap()), 12);
    assert_eq!(i64::from_le_bytes(mouse[16..24].try_into().unwrap()), -7);
    assert_eq!(i64::from_le_bytes(mouse[24..32].try_into().unwrap()), 3);
}

#[test]
fn temporal_and_relative_queries_use_the_retained_reading_history() {
    let mut h = harness();
    seed_inputs(&h);
    h.clock.advance(1000);
    assert!(h.state.set_xinput_controller(
        0,
        Some(XInputControllerState {
            buttons: 0x2000,
            left_trigger: 1,
            right_trigger: 2,
            left_x: 3,
            left_y: 4,
            right_x: 5,
            right_y: 6,
        }),
    ));
    let root = create(&mut h);
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, 0, OUT]
        ),
        0
    );
    let newest = u64_at(&h, OUT);

    // The fifth argument of GetPreviousReading/GetNextReading is the output
    // pointer and follows the Win64 stack-argument layout at rsp+40.
    h.memory.write_u64(0x8000 + 40, OUT).expect("fifth arg");
    h.memory.write_u64(OUT, 0).expect("clear");
    assert_eq!(
        input(
            &mut h,
            "InputGetPreviousReading",
            [root, newest, KIND_GAMEPAD, 0]
        ),
        0
    );
    let first = u64_at(&h, OUT);
    assert_ne!(first, 0);
    assert_ne!(first, newest);

    h.memory.write_u64(OUT, 0).expect("clear");
    assert_eq!(
        input(
            &mut h,
            "InputGetNextReading",
            [root, first, KIND_GAMEPAD, 0]
        ),
        0
    );
    let next = u64_at(&h, OUT);
    assert_eq!(
        input(
            &mut h,
            "ReadingGetSequenceNumber",
            [next, KIND_GAMEPAD, 0, 0]
        ),
        input(
            &mut h,
            "ReadingGetSequenceNumber",
            [newest, KIND_GAMEPAD, 0, 0]
        ),
        "next gamepad reading skips unrelated keyboard/mouse history"
    );

    assert_eq!(
        input(&mut h, "InputGetTemporalReading", [root, 50, 0, OUT]),
        0
    );
    let temporal = u64_at(&h, OUT);
    assert_ne!(temporal, 0);
    assert_eq!(
        input(&mut h, "ReadingGetTimestamp", [temporal, 0, 0, 0]),
        0,
        "the first XInput mirror reading reports its true zero timestamp \
         although the host model stores it clamped"
    );
}

#[test]
fn nulls_unknown_interfaces_and_missing_readings_have_explicit_results() {
    let mut h = harness();
    assert_eq!(
        invoke(&mut h, PUBLIC, "GameInputCreate", [0, 0, 0, 0]),
        E_POINTER
    );
    let root = create(&mut h);
    assert_eq!(
        input(&mut h, "InputGetCurrentReading", [root, KIND_GAMEPAD, 0, 0]),
        E_POINTER
    );
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, 0, OUT]
        ),
        READING_NOT_FOUND
    );
    h.memory
        .write_bytes(OUT + 0x200, &[0xaa; 16])
        .expect("unknown iid");
    assert_eq!(
        input(&mut h, "InputQueryInterface", [root, OUT + 0x200, OUT, 0]),
        E_NOINTERFACE
    );
    assert_eq!(u64_at(&h, OUT), 0);
}

#[test]
fn reading_devices_expose_bounded_info_and_find_device_from_id() {
    let mut h = harness();
    seed_inputs(&h);
    let root = create(&mut h);
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, 0, OUT]
        ),
        0
    );
    let reading = u64_at(&h, OUT);
    h.memory.write_u64(OUT + 8, 0).expect("clear device");
    assert_eq!(
        input(&mut h, "ReadingGetDevice", [reading, OUT + 8, 0, 0]),
        0
    );
    let device = u64_at(&h, OUT + 8);
    assert_ne!(device, 0);
    assert_eq!(
        input(&mut h, "DeviceGetDeviceStatus", [device, 0, 0, 0]),
        1 | 2
    );
    let info = input(&mut h, "DeviceGetDeviceInfo", [device, 0, 0, 0]);
    assert_ne!(info, 0);
    let header = read::<120>(&h, info);
    assert_eq!(u32::from_le_bytes(header[0..4].try_into().unwrap()), 0x140);
    assert_eq!(u16::from_le_bytes(header[4..6].try_into().unwrap()), 0x045e);
    assert_eq!(u16::from_le_bytes(header[6..8].try_into().unwrap()), 0x0b12);
    assert_eq!(
        u32::from_le_bytes(header[104..108].try_into().unwrap()),
        0x4000e
    );

    h.memory.write_u64(OUT, 0).expect("clear find output");
    assert_eq!(
        input(&mut h, "InputFindDeviceFromId", [root, info + 32, OUT, 0]),
        0
    );
    let found = u64_at(&h, OUT);
    assert_ne!(found, 0);
    assert_eq!(
        input(&mut h, "DeviceGetDeviceStatus", [found, 0, 0, 0]),
        1 | 2
    );
    h.memory
        .write_u64(OUT, 0)
        .expect("clear object find output");
    assert_eq!(
        input(&mut h, "InputFindDeviceFromObject", [root, device, OUT, 0]),
        0
    );
    assert_ne!(u64_at(&h, OUT), 0);

    h.memory
        .write_bytes(OUT + 0x40, &0.5f32.to_le_bytes())
        .expect("low motor");
    h.memory
        .write_bytes(OUT + 0x44, &1.0f32.to_le_bytes())
        .expect("high motor");
    assert_eq!(
        input(&mut h, "DeviceSetRumbleState", [device, OUT + 0x40, 0, 0]),
        0
    );
    assert_eq!(
        h.state.xinput_vibration(0),
        Some((1, 32767, 65535, true)),
        "GameInput rumble reaches the mirrored XInput motor command"
    );

    h.memory.write_u64(OUT, 0).expect("clear keyboard reading");
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_KEYBOARD, 0, OUT]
        ),
        0
    );
    let keyboard_reading = u64_at(&h, OUT);
    h.memory
        .write_u64(OUT + 8, 0)
        .expect("clear keyboard device");
    assert_eq!(
        input(
            &mut h,
            "ReadingGetDevice",
            [keyboard_reading, OUT + 8, 0, 0]
        ),
        0
    );
    let keyboard_device = u64_at(&h, OUT + 8);
    let keyboard_info_owner = input(&mut h, "DeviceGetDeviceInfo", [keyboard_device, 0, 0, 0]);
    let keyboard_info = h
        .memory
        .read_u64(keyboard_info_owner + 208)
        .expect("keyboard info pointer");
    assert_eq!(
        h.memory
            .read_u32(keyboard_info + 8)
            .expect("keyboard key count"),
        256,
        "the synthetic bitmap exposes virtual keys 0 through 255 inclusive"
    );

    assert!(h.state.set_xinput_controller(0, None));
    assert_eq!(input(&mut h, "DeviceGetDeviceStatus", [device, 0, 0, 0]), 0);
    h.memory
        .write_u64(OUT, 0)
        .expect("clear disconnected find output");
    assert_eq!(
        input(&mut h, "InputFindDeviceFromId", [root, info + 32, OUT, 0]),
        0x838a_0001
    );
}

#[test]
fn keyboard_buffer_and_reading_reference_boundaries_are_explicit() {
    let mut h = harness();
    seed_inputs(&h);
    let root = create(&mut h);
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_KEYBOARD, 0, OUT]
        ),
        0
    );
    let reading = u64_at(&h, OUT);
    assert_eq!(
        input(&mut h, "ReadingGetKeyState", [reading, 1, 0, 0]),
        0,
        "a null key-state buffer writes and returns nothing"
    );
    assert_eq!(
        input(&mut h, "ReadingGetKeyState", [reading, 0, OUT + 0x180, 0]),
        1,
        "a zero-capacity query reports the number of pressed keys"
    );
    assert_eq!(
        input(
            &mut h,
            "ReadingGetGamepadState",
            [reading, OUT + 0x180, 0, 0]
        ),
        0,
        "a keyboard reading is not a gamepad reading"
    );
    h.memory.write_u64(0x8000 + 40, OUT).expect("fifth arg");
    assert_eq!(
        input(
            &mut h,
            "InputGetNextReading",
            [root, root, KIND_KEYBOARD, 0]
        ),
        0x8007_0057,
        "a non-reading reference object is rejected"
    );
}

#[test]
fn disconnected_devices_raw_reports_haptics_and_release_counts_are_bounded() {
    let mut h = harness();
    seed_inputs(&h);
    let root = create(&mut h);
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, 0, OUT]
        ),
        0
    );
    let reading = u64_at(&h, OUT);
    assert_eq!(input(&mut h, "ReadingAddRef", [reading, 0, 0, 0]), 2);
    assert_eq!(input(&mut h, "ReadingRelease", [reading, 0, 0, 0]), 1);

    h.memory.write_u64(OUT + 8, 0).expect("clear device");
    input(&mut h, "ReadingGetDevice", [reading, OUT + 8, 0, 0]);
    let device = u64_at(&h, OUT + 8);
    h.memory.write_u64(OUT + 0x20, 0).expect("clear raw");
    assert_eq!(
        input(
            &mut h,
            "DeviceCreateRawDeviceReport",
            [device, 1, 0, OUT + 0x20]
        ),
        0x8000_4001,
        "raw HID report creation is an explicit unsupported boundary"
    );
    assert_eq!(u64_at(&h, OUT + 0x20), 0);
    assert_eq!(
        input(&mut h, "DeviceSetHapticMotorState", [device, 0, 0, 0]),
        0x8000_4001,
        "haptic playback is not silently claimed without an output path"
    );

    assert!(h.state.set_xinput_controller(0, None));
    h.memory.write_u64(OUT, 0).expect("clear reading");
    assert_eq!(
        input(
            &mut h,
            "InputGetCurrentReading",
            [root, KIND_GAMEPAD, device, OUT]
        ),
        0x838a_0001
    );
    assert_eq!(u64_at(&h, OUT), 0);

    assert_eq!(input(&mut h, "ReadingRelease", [reading, 0, 0, 0]), 0);
    assert_eq!(
        input(&mut h, "ReadingGetInputKind", [reading, 0, 0, 0]),
        0x8007_0057,
        "a released reading handle is no longer a live COM object"
    );
}

#[test]
fn callback_registration_capacity_is_explicitly_bounded() {
    let mut h = harness();
    h.memory
        .map_region_with_data(0x30_0000, 1, MemoryPermissions::READ_EXECUTE, &[0xc3])
        .expect("map callback");
    let root = create(&mut h);
    for index in 0..64 {
        h.memory.write_u64(0x8000 + 40, 0).expect("context");
        h.memory
            .write_u64(0x8000 + 48, 0x30_0000)
            .expect("callback");
        h.memory.write_u64(0x8000 + 56, OUT).expect("token out");
        assert_eq!(
            input(
                &mut h,
                "InputRegisterReadingCallback",
                [root, 0, KIND_GAMEPAD, 0]
            ),
            0,
            "registration {index}"
        );
        assert_ne!(u64_at(&h, OUT), 0);
    }
    h.memory.write_u64(0x8000 + 40, 0).expect("context");
    h.memory
        .write_u64(0x8000 + 48, 0x30_0000)
        .expect("callback");
    h.memory.write_u64(0x8000 + 56, OUT).expect("token out");
    assert_eq!(
        input(
            &mut h,
            "InputRegisterReadingCallback",
            [root, 0, KIND_GAMEPAD, 0]
        ),
        0x8007_000e,
        "the sixty-fifth registration hits the documented host callback bound"
    );
    assert_eq!(u64_at(&h, OUT), 0);
}
