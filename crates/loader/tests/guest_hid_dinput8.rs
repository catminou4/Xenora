// SPDX-License-Identifier: GPL-3.0-or-later

//! An original guest PE crosses the synthetic SetupAPI, HID and DirectInput
//! layers on both CPU engines. The fixture service publishes host readings
//! through the existing public input boundary.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::{ImportRegistry, ServiceStatus};
use xenora_loader::services::{
    Clock, MockClock, ServicesState, XInputControllerState, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/hid-dinput8/hid_dinput8.exe");
const BUDGET: usize = 5_000_000;

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_6000_0000,
        stack_top: 0x2_1001_0000,
        tls_base: 0x3_1000_0000,
    }
}

fn pad(buttons: u16) -> XInputControllerState {
    XInputControllerState {
        buttons,
        left_trigger: 255,
        right_trigger: 128,
        left_x: 32767,
        left_y: -32768,
        right_x: 100,
        right_y: 0,
    }
}

fn instance() -> (Arc<ServicesState>, ImportRegistry) {
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock.clone()));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));

    assert!(state.set_xinput_controller_with_vibration(0, Some(pad(0x1001)), true));
    assert!(state.publish_gameinput_keyboard_state([0, 2, 0, 0], 100));
    assert!(state.publish_gameinput_mouse_state(12, -7, 3, 1 | 4, 200));

    let publish_state = Arc::clone(&state);
    registry.register_with_status(
        "xenora_hid_fixture.dll",
        "FixturePublish",
        ServiceStatus::Partial,
        move |args, _, _| {
            clock.advance(10_000);
            match args.rcx {
                1 => {
                    assert!(publish_state.set_xinput_controller_with_vibration(
                        0,
                        Some(pad(0x2001)),
                        true
                    ));
                }
                2 => {
                    for step in 0..24 {
                        clock.advance(10_000);
                        let buttons = if step % 2 == 0 { 0x1001 } else { 0x2001 };
                        assert!(publish_state.set_xinput_controller_with_vibration(
                            0,
                            Some(pad(buttons)),
                            true
                        ));
                    }
                }
                3 => assert!(publish_state.set_xinput_controller(0, None)),
                4 => assert!(publish_state.set_xinput_controller_with_vibration(
                    0,
                    Some(pad(0x1001)),
                    true
                )),
                5 => clock.advance(500_000),
                6 => {
                    let Some((_, left, right, _)) = publish_state.xinput_vibration(0) else {
                        return Ok(1);
                    };
                    if left != 32767 || right != 32767 {
                        return Ok(2);
                    }
                }
                7 => {
                    let Some((_, left, right, _)) = publish_state.xinput_vibration(0) else {
                        return Ok(1);
                    };
                    if left != 0 || right != 0 {
                        return Ok(2);
                    }
                }
                8 => {
                    let Some((_, left, right, _)) = publish_state.xinput_vibration(0) else {
                        return Ok(1);
                    };
                    if left != 32767 || right != 32767 {
                        return Ok(2);
                    }
                }
                9 => {
                    let timestamp = clock.performance_count() / 10;
                    assert!(publish_state.publish_gameinput_mouse_state(
                        20,
                        -10,
                        2,
                        1 | 4,
                        timestamp
                    ));
                }
                _ => return Ok(1),
            }
            Ok(0)
        },
    );
    (state, registry)
}

#[test]
fn hid_dinput8_dbt_quantum_one() {
    let (state, registry) = instance();
    let result =
        run_synthetic_startup_scheduled(IMAGE, layout(), registry, state, BUDGET, 1, |_| {})
            .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn hid_dinput8_dbt_quantum_sixty_four() {
    let (state, registry) = instance();
    let result =
        run_synthetic_startup_scheduled(IMAGE, layout(), registry, state, BUDGET, 64, |_| {})
            .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn hid_dinput8_interpreter() {
    let (state, registry) = instance();
    let result = run_synthetic_startup_interpreted_scheduled(
        IMAGE,
        layout(),
        registry,
        state,
        BUDGET,
        64,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}
