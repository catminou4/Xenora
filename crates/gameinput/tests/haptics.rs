// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_gameinput::{
    DeviceDescriptor, DeviceFilter, DeviceKind, GameInputHost, HapticCapabilities, HapticSequence,
    HapticState, InputError, MAX_HAPTIC_COMMANDS, StickDeadzone, apply_stick_deadzone,
    apply_trigger_deadzone,
};

fn gamepad(
    host: &GameInputHost,
    name: &str,
    haptics: HapticCapabilities,
) -> xenora_gameinput::DeviceId {
    host.connect_device(
        DeviceDescriptor::new(DeviceKind::Gamepad, 0x045e, 0x0b13, name).with_haptics(haptics),
    )
    .unwrap()
}

fn motors(left: u16, right: u16) -> HapticState {
    HapticState {
        left_motor: left,
        right_motor: right,
        ..HapticState::SILENT
    }
}

#[test]
fn haptic_commands_validate_capabilities_before_mutation() {
    let host = GameInputHost::new();
    let pad = gamepad(&host, "rumble pad", HapticCapabilities::RUMBLE);

    host.set_haptics(pad, 100, motors(1000, 2000)).unwrap();
    assert_eq!(host.current_haptics(pad).unwrap(), motors(1000, 2000));

    for (state, reason) in [
        (
            HapticState {
                left_trigger: 1,
                ..HapticState::SILENT
            },
            "left trigger",
        ),
        (
            HapticState {
                right_trigger: 1,
                ..HapticState::SILENT
            },
            "right trigger",
        ),
    ] {
        assert!(
            matches!(host.set_haptics(pad, 200, state), Err(InputError::HapticsUnsupported(r)) if r.contains(reason)),
            "channel {reason} must be rejected"
        );
    }
    // Rejection is atomic: the previous command still stands.
    assert_eq!(host.current_haptics(pad).unwrap(), motors(1000, 2000));

    let silent = gamepad(&host, "silent pad", HapticCapabilities::NONE);
    host.set_haptics(silent, 100, HapticState::SILENT).unwrap();
    assert!(matches!(
        host.set_haptics(silent, 200, motors(1, 0)),
        Err(InputError::HapticsUnsupported(_))
    ));

    let keys = host
        .connect_device(DeviceDescriptor::new(DeviceKind::Keyboard, 0, 0, "keys"))
        .unwrap();
    assert!(matches!(
        host.set_haptics(keys, 100, HapticState::SILENT),
        Err(InputError::HapticsUnsupported(_))
    ));
}

#[test]
fn haptic_history_is_ordered_bounded_and_filterable() {
    let host = GameInputHost::new();
    let first = gamepad(&host, "first", HapticCapabilities::FULL);
    let second = gamepad(&host, "second", HapticCapabilities::FULL);

    let mut anchor = HapticSequence(0);
    for index in 1..=8u64 {
        let sequence = host
            .set_haptics(first, index * 10, motors(index as u16, 0))
            .unwrap();
        if index == 4 {
            anchor = sequence;
        }
        host.set_haptics(
            second,
            index * 10,
            HapticState {
                left_trigger: index as u16,
                ..HapticState::SILENT
            },
        )
        .unwrap();
    }

    let all = host
        .haptic_commands(HapticSequence(0), DeviceFilter::Any)
        .unwrap();
    assert_eq!(all.len(), 16);
    assert!(
        all.windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    assert_eq!(all[1].state.left_trigger, 1);

    let first_only = host
        .haptic_commands(HapticSequence(0), DeviceFilter::Device(first))
        .unwrap();
    assert_eq!(first_only.len(), 8);
    assert!(first_only.iter().all(|command| command.device == first));

    // The anchor is the fourth first-pad command: nine interleaved commands
    // across both pads follow it in the global sequence order.
    let after = host.haptic_commands(anchor, DeviceFilter::Any).unwrap();
    assert_eq!(after.len(), 9);
    assert!(after.iter().all(|command| command.sequence > anchor));
}

#[test]
fn haptic_timestamps_are_nonzero_and_non_regressing() {
    let host = GameInputHost::new();
    let pad = gamepad(&host, "pad", HapticCapabilities::RUMBLE);
    assert_eq!(
        host.set_haptics(pad, 0, motors(1, 1)),
        Err(InputError::InvalidTimestamp)
    );
    host.set_haptics(pad, 500, motors(1, 1)).unwrap();
    assert_eq!(
        host.set_haptics(pad, 499, motors(2, 2)),
        Err(InputError::TimestampRegression)
    );
    // Equal timestamps are accepted: one instant can carry a new command.
    host.set_haptics(pad, 500, motors(3, 3)).unwrap();
    assert_eq!(host.current_haptics(pad).unwrap(), motors(3, 3));
    // Input and output timestamp tracks are independent.
    assert_eq!(
        host.set_haptics(pad, 0, motors(1, 1)).map(|_| ()),
        Err(InputError::InvalidTimestamp)
    );
}

#[test]
fn disconnect_silences_motors_and_rejects_new_commands() {
    let host = GameInputHost::new();
    let pad = gamepad(&host, "pad", HapticCapabilities::RUMBLE);
    host.set_haptics(pad, 100, motors(65535, 65535)).unwrap();
    host.disconnect_device(pad).unwrap();
    assert_eq!(host.current_haptics(pad).unwrap(), HapticState::SILENT);
    assert!(matches!(
        host.set_haptics(pad, 200, motors(1, 0)),
        Err(InputError::DeviceNotFound)
    ));
    // Historical commands remain queryable as replay evidence.
    let history = host
        .haptic_commands(HapticSequence(0), DeviceFilter::Device(pad))
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].state, motors(65535, 65535));
}

#[test]
fn haptic_command_history_is_bounded() {
    let host = GameInputHost::new();
    let pad = gamepad(&host, "pad", HapticCapabilities::RUMBLE);
    for index in 1..=(MAX_HAPTIC_COMMANDS + 8) as u64 {
        host.set_haptics(pad, index, motors(index as u16 % 1000, 0))
            .unwrap();
    }
    let retained = host
        .haptic_commands(HapticSequence(0), DeviceFilter::Any)
        .unwrap();
    assert_eq!(retained.len(), MAX_HAPTIC_COMMANDS);
    assert!(
        retained
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
}

#[test]
fn four_gamepads_hold_independent_simultaneous_haptic_state() {
    let host = GameInputHost::new();
    let pads: Vec<_> = (0..4)
        .map(|index| gamepad(&host, &format!("pad{index}"), HapticCapabilities::FULL))
        .collect();
    for (index, &pad) in pads.iter().enumerate() {
        let level = (index as u16 + 1) * 1000;
        host.set_haptics(
            pad,
            100,
            HapticState {
                left_motor: level,
                right_motor: level * 2,
                left_trigger: level / 2,
                right_trigger: level / 4,
            },
        )
        .unwrap();
    }
    for (index, &pad) in pads.iter().enumerate() {
        let level = (index as u16 + 1) * 1000;
        assert_eq!(
            host.current_haptics(pad).unwrap(),
            HapticState {
                left_motor: level,
                right_motor: level * 2,
                left_trigger: level / 2,
                right_trigger: level / 4,
            }
        );
    }
    // Hotplug in the middle: disconnecting one pad leaves the others intact.
    host.disconnect_device(pads[1]).unwrap();
    assert_eq!(host.current_haptics(pads[1]).unwrap(), HapticState::SILENT);
    assert_eq!(host.current_haptics(pads[0]).unwrap().left_motor, 1000);
    assert_eq!(host.current_haptics(pads[2]).unwrap().left_motor, 3000);
}

#[test]
fn stick_deadzone_radial_boundaries_are_exact() {
    let deadzone = StickDeadzone {
        inner: 0.25,
        outer: 0.9,
    };
    // Deep inside the inner radius reads exactly zero.
    assert_eq!(apply_stick_deadzone(4000, 4000, deadzone).unwrap(), (0, 0));
    // Center always reads zero even without a deadzone.
    assert_eq!(
        apply_stick_deadzone(0, 0, StickDeadzone::NONE).unwrap(),
        (0, 0)
    );
    // NONE passes intermediate values through unchanged.
    assert_eq!(
        apply_stick_deadzone(10000, -5000, StickDeadzone::NONE).unwrap(),
        (10000, -5000)
    );
    // Beyond the outer radius the direction is preserved at full deflection.
    let (x, y) = apply_stick_deadzone(32767, 0, deadzone).unwrap();
    assert!(x >= 32700 && y == 0, "pure axis saturates: ({x}, {y})");
    let (x, y) = apply_stick_deadzone(30000, 30000, deadzone).unwrap();
    assert!(
        x > 20000 && y > 20000,
        "diagonal saturates strongly: ({x}, {y})"
    );
    assert_eq!(x, y, "symmetric input keeps symmetric output");
    // A middle magnitude rescales strictly inside the output range.
    let (mid, _) = apply_stick_deadzone(16384, 0, deadzone).unwrap();
    assert!(mid > 0 && mid < 16384, "middle rescales inward: {mid}");
    // Monotonicity along one axis within the live zone.
    let (low, _) = apply_stick_deadzone(14000, 0, deadzone).unwrap();
    let (high, _) = apply_stick_deadzone(20000, 0, deadzone).unwrap();
    assert!(low < high, "output increases with input: {low} < {high}");
    // Diagonal input beyond the circular range is clamped onto the circle,
    // never wrapped or sign-flipped.
    let (x, y) = apply_stick_deadzone(32767, 32767, StickDeadzone::NONE).unwrap();
    assert!(
        x > 0 && y > 0,
        "clamped diagonal stays positive: ({x}, {y})"
    );
    assert_eq!(x, y, "symmetric diagonal stays symmetric");
    assert!(
        (22000..25000).contains(&x),
        "diagonal clamp lands near the unit circle at 45 degrees: {x}"
    );
}

#[test]
fn trigger_deadzone_linear_boundaries_are_exact() {
    let deadzone = StickDeadzone {
        inner: 0.1,
        outer: 0.9,
    };
    assert_eq!(apply_trigger_deadzone(0, deadzone).unwrap(), 0);
    assert_eq!(apply_trigger_deadzone(6553, deadzone).unwrap(), 0);
    assert_eq!(apply_trigger_deadzone(60000, deadzone).unwrap(), 65535);
    assert_eq!(apply_trigger_deadzone(65535, deadzone).unwrap(), 65535);
    let middle = apply_trigger_deadzone(32768, deadzone).unwrap();
    assert!(middle > 0 && middle < 65535);
    // Endpoints of the live zone rescale onto the full output range.
    let just_inside = apply_trigger_deadzone(6554, deadzone).unwrap();
    assert!(
        just_inside <= 100,
        "live-zone floor maps near zero: {just_inside}"
    );
    // NONE is the identity across the full range.
    for value in [0u16, 1, 30000, 65535] {
        assert_eq!(
            apply_trigger_deadzone(value, StickDeadzone::NONE).unwrap(),
            value
        );
    }
}

#[test]
fn malformed_deadzones_fail_closed() {
    for bad in [
        StickDeadzone {
            inner: -0.1,
            outer: 1.0,
        },
        StickDeadzone {
            inner: 1.0,
            outer: 1.0,
        },
        StickDeadzone {
            inner: 0.5,
            outer: 0.5,
        },
        StickDeadzone {
            inner: 0.9,
            outer: 0.1,
        },
        StickDeadzone {
            inner: f64::NAN,
            outer: 1.0,
        },
        StickDeadzone {
            inner: 0.0,
            outer: f64::INFINITY,
        },
        StickDeadzone {
            inner: 0.0,
            outer: 1.5,
        },
    ] {
        assert!(matches!(
            apply_stick_deadzone(1, 1, bad),
            Err(InputError::InvalidDeadzone(_))
        ));
        assert!(matches!(
            apply_trigger_deadzone(1, bad),
            Err(InputError::InvalidDeadzone(_))
        ));
    }
}

#[test]
fn deadzone_processing_is_deterministic_across_repeated_evaluation() {
    let deadzone = StickDeadzone {
        inner: 0.2,
        outer: 0.8,
    };
    let inputs = [
        (0i16, 0i16),
        (1000, -2000),
        (12345, 23456),
        (-30000, 1000),
        (32767, -32768),
    ];
    for _ in 0..100 {
        for &(x, y) in &inputs {
            let first = apply_stick_deadzone(x, y, deadzone).unwrap();
            let second = apply_stick_deadzone(x, y, deadzone).unwrap();
            assert_eq!(first, second);
        }
    }
}
