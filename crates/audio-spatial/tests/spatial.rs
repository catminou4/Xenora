// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent geometric regression checks for spatial calculations.
//!
//! Expected values are derived directly from vector projection, circular
//! constant-power pairwise panning, piecewise-linear interpolation and the
//! nonrelativistic Doppler equation documented in the crate. They are not
//! outputs copied from Microsoft X3DAudio or from this implementation.

use std::f64::consts::FRAC_PI_2;

use xenora_audio_spatial::{
    DistanceCurve, DistanceCurvePoint, Emitter, Listener, SpatialError, SpeakerLayout, Vector3,
    calculate_mono, convert_z_handedness,
};

fn listener(position: Vector3) -> Listener {
    Listener::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        position,
        Vector3::zero(),
    )
    .unwrap()
}

fn emitter(position: Vector3, scaler: f64) -> Emitter {
    Emitter::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        position,
        Vector3::zero(),
        scaler,
        1.0,
        None,
        None,
        None,
        None,
    )
    .unwrap()
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: actual {actual}, expected {expected}"
    );
}

#[test]
fn handedness_conversion_negates_z_and_is_symmetric() {
    let vector = Vector3::new(1.0, -2.0, 3.0);
    assert_eq!(convert_z_handedness(vector), Vector3::new(1.0, -2.0, -3.0));
    assert_eq!(convert_z_handedness(convert_z_handedness(vector)), vector);
}

#[test]
fn listener_basis_projects_right_front_up_and_rotation_correctly() {
    let reference = listener(Vector3::zero());
    let source = emitter(Vector3::new(10.0, 0.0, 0.0), 20.0);
    let mut matrix = [0.0f32; 2];
    let result = calculate_mono(&reference, &source, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.azimuth, FRAC_PI_2, 1.0e-12, "right azimuth");
    assert_close(
        result.emitter_to_listener_distance,
        10.0,
        1.0e-12,
        "distance",
    );

    // Facing world +X with up +Y makes the listener's right vector world -Z.
    // A source at world +Z is therefore 90 degrees to the listener's left.
    let rotated = Listener::new(
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::zero(),
        Vector3::zero(),
    )
    .unwrap();
    let source = emitter(Vector3::new(0.0, 0.0, 10.0), 20.0);
    let result = calculate_mono(&rotated, &source, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.azimuth, -FRAC_PI_2, 1.0e-12, "rotated azimuth");
}

#[test]
fn stereo_front_uses_equal_power_and_exact_speaker_azimuth_is_exclusive() {
    let reference = listener(Vector3::zero());
    let mut matrix = [9.0f32; 2];

    let front = emitter(Vector3::new(0.0, 0.0, 10.0), 10.0);
    let result = calculate_mono(&reference, &front, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_eq!(result.azimuth, 0.0);
    assert_close(matrix[0] as f64, 0.5f64.sqrt(), 1.0e-7, "front left gain");
    assert_close(matrix[1] as f64, 0.5f64.sqrt(), 1.0e-7, "front right gain");
    assert_close(
        f64::from(matrix[0]).mul_add(
            f64::from(matrix[0]),
            f64::from(matrix[1]) * f64::from(matrix[1]),
        ),
        1.0,
        1.0e-6,
        "stereo power",
    );

    let thirty_degrees_right = emitter(Vector3::new(5.0, 0.0, 5.0 * 3.0f64.sqrt()), 10.0);
    calculate_mono(
        &reference,
        &thirty_degrees_right,
        SpeakerLayout::Stereo,
        &mut matrix,
    )
    .unwrap();
    assert_close(matrix[0] as f64, 0.0, 1.0e-7, "exact azimuth left gain");
    assert_close(matrix[1] as f64, 1.0, 1.0e-7, "exact azimuth right gain");
}

#[test]
fn surround51_center_side_back_lfe_and_energy_are_deterministic() {
    let reference = listener(Vector3::zero());
    let mut matrix = [0.0f32; 6];

    let front = emitter(Vector3::new(0.0, 0.0, 10.0), 10.0);
    calculate_mono(
        &reference,
        &front,
        SpeakerLayout::Surround5Point1,
        &mut matrix,
    )
    .unwrap();
    assert_eq!(matrix, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);

    let right = emitter(Vector3::new(10.0, 0.0, 0.0), 10.0);
    calculate_mono(
        &reference,
        &right,
        SpeakerLayout::Surround5Point1,
        &mut matrix,
    )
    .unwrap();
    assert_close(matrix[1] as f64, 0.5, 1.0e-7, "side front-right gain");
    assert_close(
        matrix[5] as f64,
        3.0f64.sqrt() / 2.0,
        1.0e-7,
        "side surround-right gain",
    );

    let exact_surround_right = emitter(Vector3::new(5.0 * 3.0f64.sqrt(), 0.0, -5.0), 10.0);
    calculate_mono(
        &reference,
        &exact_surround_right,
        SpeakerLayout::Surround5Point1,
        &mut matrix,
    )
    .unwrap();
    assert_eq!(matrix, [0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    let back = emitter(Vector3::new(0.0, 0.0, -10.0), 10.0);
    calculate_mono(
        &reference,
        &back,
        SpeakerLayout::Surround5Point1,
        &mut matrix,
    )
    .unwrap();
    assert_close(
        matrix[4] as f64,
        0.5f64.sqrt(),
        1.0e-7,
        "back left surround",
    );
    assert_close(
        matrix[5] as f64,
        0.5f64.sqrt(),
        1.0e-7,
        "back right surround",
    );
    assert_eq!(matrix[3], 0.0, "LFE carries no positional mono signal");
    let power: f64 = matrix
        .iter()
        .map(|gain| f64::from(*gain) * f64::from(*gain))
        .sum();
    assert_close(power, 1.0, 1.0e-6, "surround power");
}

#[test]
fn surround71_uses_side_then_back_order_and_wraparound_pairing() {
    let reference = listener(Vector3::zero());
    let mut matrix = [0.0f32; 8];
    let side_right = emitter(Vector3::new(10.0, 0.0, 0.0), 10.0);
    calculate_mono(
        &reference,
        &side_right,
        SpeakerLayout::Surround7Point1,
        &mut matrix,
    )
    .unwrap();
    assert_eq!(matrix[5], 1.0, "side-right is output index five");
    assert_eq!(matrix[3], 0.0, "LFE remains silent");

    let back_left = emitter(Vector3::new(-5.0, 0.0, -5.0 * 3.0f64.sqrt()), 10.0);
    calculate_mono(
        &reference,
        &back_left,
        SpeakerLayout::Surround7Point1,
        &mut matrix,
    )
    .unwrap();
    assert_close(matrix[6] as f64, 1.0, 1.0e-7, "back-left gain");
    assert!(
        matrix
            .iter()
            .enumerate()
            .all(|(index, gain)| { index == 3 || index == 6 || *gain == 0.0 })
    );
}

#[test]
fn elevation_is_reported_but_horizontal_panning_uses_front_for_overhead_source() {
    let reference = listener(Vector3::zero());
    let overhead = emitter(Vector3::new(0.0, 10.0, 0.0), 10.0);
    let mut matrix = [0.0f32; 2];
    let result = calculate_mono(&reference, &overhead, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.elevation, FRAC_PI_2, 1.0e-12, "overhead elevation");
    assert_eq!(result.azimuth, 0.0);
    assert_close(matrix[0] as f64, 0.5f64.sqrt(), 1.0e-7, "overhead left");
    assert_close(matrix[1] as f64, 0.5f64.sqrt(), 1.0e-7, "overhead right");
}

#[test]
fn documented_default_distance_responses_match_piecewise_expectations() {
    let reference = listener(Vector3::zero());
    let mut matrix = [0.0f32; 2];

    let inside = emitter(Vector3::new(0.0, 0.0, 1.0), 2.0);
    let result = calculate_mono(&reference, &inside, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.volume_gain, 1.0, 1.0e-12, "inside volume");
    assert_close(
        result.lpf_direct_coefficient,
        0.875,
        1.0e-12,
        "inside direct LPF",
    );
    assert_close(result.lpf_reverb_coefficient, 0.75, 1.0e-12, "reverb LPF");
    assert_close(result.reverb_level, 0.5, 1.0e-12, "inside reverb");

    let outside = emitter(Vector3::new(0.0, 0.0, 4.0), 2.0);
    let result = calculate_mono(&reference, &outside, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.volume_gain, 0.5, 1.0e-12, "inverse-distance volume");
    assert_close(
        result.lpf_direct_coefficient,
        0.75,
        1.0e-12,
        "clamped direct LPF",
    );
    assert_close(result.reverb_level, 0.0, 1.0e-12, "clamped reverb");
}

#[test]
fn custom_piecewise_curve_interpolates_independently() {
    let curve = DistanceCurve::new(&[
        DistanceCurvePoint {
            distance: 0.0,
            value: 1.0,
        },
        DistanceCurvePoint {
            distance: 0.5,
            value: 0.5,
        },
        DistanceCurvePoint {
            distance: 1.0,
            value: 0.25,
        },
    ])
    .unwrap();
    assert_close(curve.evaluate(0.25), 0.75, 1.0e-12, "curve interpolation");
    assert_eq!(curve.evaluate(-1.0), 1.0);
    assert_eq!(curve.evaluate(2.0), 0.25);

    let mut custom = emitter(Vector3::new(0.0, 0.0, 0.5), 2.0);
    custom.volume_curve = Some(curve);
    let reference = listener(Vector3::zero());
    let mut matrix = [0.0f32; 2];
    let result = calculate_mono(&reference, &custom, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(result.volume_gain, 0.75, 1.0e-12, "custom volume gain");
}

#[test]
fn doppler_signs_match_moving_source_and_observer_physics() {
    let reference = listener(Vector3::zero());
    let mut matrix = [0.0f32; 2];

    let mut approaching = emitter(Vector3::new(0.0, 0.0, 10.0), 10.0);
    approaching.velocity = Vector3::new(0.0, 0.0, 10.0);
    let result =
        calculate_mono(&reference, &approaching, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_close(
        result.emitter_velocity_component,
        10.0,
        1.0e-12,
        "emitter component",
    );
    assert_close(
        result.doppler_factor,
        343.0 / 333.0,
        1.0e-12,
        "approaching source factor",
    );

    let mut receding_listener = listener(Vector3::zero());
    receding_listener.velocity = Vector3::new(0.0, 0.0, 10.0);
    let stationary = emitter(Vector3::new(0.0, 0.0, 10.0), 10.0);
    let result = calculate_mono(
        &receding_listener,
        &stationary,
        SpeakerLayout::Stereo,
        &mut matrix,
    )
    .unwrap();
    assert_close(
        result.listener_velocity_component,
        10.0,
        1.0e-12,
        "listener component",
    );
    assert_close(
        result.doppler_factor,
        333.0 / 343.0,
        1.0e-12,
        "receding listener factor",
    );

    let mut disabled = stationary.clone();
    disabled.doppler_scaler = 0.0;
    let result = calculate_mono(&reference, &disabled, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert_eq!(result.doppler_factor, 1.0);
}

#[test]
fn emitter_angle_is_measured_against_emitter_front_orientation() {
    let reference = listener(Vector3::zero());
    let source = emitter(Vector3::new(-10.0, 0.0, 0.0), 20.0);
    let mut matrix = [0.0f32; 2];
    let result = calculate_mono(&reference, &source, SpeakerLayout::Stereo, &mut matrix).unwrap();
    // The emitter faces world +Z while the listener is world +X from it.
    assert_close(
        result.emitter_to_listener_angle,
        FRAC_PI_2,
        1.0e-12,
        "emitter interior angle",
    );
}

#[test]
fn invalid_orientation_curve_scaler_matrix_and_nonfinite_inputs_are_rejected() {
    assert_eq!(
        Listener::new(
            Vector3::new(0.0, 0.0, 2.0),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::zero(),
            Vector3::zero(),
        )
        .err(),
        Some(SpatialError::InvalidOrientation)
    );
    assert_eq!(
        Listener::new(
            Vector3::new(0.0, 0.0, 1.0),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::new(f64::NAN, 0.0, 0.0),
            Vector3::zero(),
        )
        .err(),
        Some(SpatialError::NonFiniteInput)
    );
    let bad_curve = [DistanceCurvePoint {
        distance: 0.0,
        value: 1.5,
    }];
    assert_eq!(
        DistanceCurve::new(&bad_curve).err(),
        Some(SpatialError::InvalidCurve)
    );

    let reference = listener(Vector3::zero());
    let source = emitter(Vector3::new(0.0, 0.0, 1.0), 1.0);
    let mut wrong_matrix = [0.0f32; 3];
    assert_eq!(
        calculate_mono(
            &reference,
            &source,
            SpeakerLayout::Stereo,
            &mut wrong_matrix
        )
        .err(),
        Some(SpatialError::InvalidChannelCount)
    );
}

#[test]
fn invalid_scalers_are_rejected_by_constructor() {
    let invalid = Emitter::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::zero(),
        Vector3::zero(),
        0.0,
        1.0,
        None,
        None,
        None,
        None,
    );
    assert_eq!(invalid.err(), Some(SpatialError::InvalidDistanceScaler));

    let invalid = Emitter::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::zero(),
        Vector3::zero(),
        1.0,
        -1.0,
        None,
        None,
        None,
        None,
    );
    assert_eq!(invalid.err(), Some(SpatialError::InvalidDopplerScaler));
}

#[test]
fn extreme_finite_velocity_produces_bounded_finite_doppler_factor() {
    let reference = listener(Vector3::zero());
    let mut fast = emitter(Vector3::new(0.0, 0.0, 10.0), 10.0);
    fast.velocity = Vector3::new(0.0, 0.0, 1.0e100);
    let mut matrix = [0.0f32; 2];
    let result = calculate_mono(&reference, &fast, SpeakerLayout::Stereo, &mut matrix).unwrap();
    assert!(result.doppler_factor.is_finite());
    assert!((0.125..=8.0).contains(&result.doppler_factor));
}

#[test]
fn rejected_mutated_orientation_leaves_matrix_untouched() {
    let reference = listener(Vector3::zero());
    let mut source = emitter(Vector3::new(0.0, 0.0, 1.0), 1.0);
    source.orient_front = Vector3::zero();
    let mut matrix = [9.0f32; 2];
    assert_eq!(
        calculate_mono(&reference, &source, SpeakerLayout::Stereo, &mut matrix).err(),
        Some(SpatialError::InvalidOrientation)
    );
    assert_eq!(matrix, [9.0, 9.0]);
}

#[test]
fn distance_curve_nonfinite_evaluation_cannot_panic() {
    let curve = DistanceCurve::new(&[
        DistanceCurvePoint {
            distance: 0.0,
            value: 0.25,
        },
        DistanceCurvePoint {
            distance: 1.0,
            value: 0.75,
        },
    ])
    .unwrap();
    assert_eq!(curve.evaluate(f64::NAN), 0.25);
    assert_eq!(curve.evaluate(f64::NEG_INFINITY), 0.25);
    assert_eq!(curve.evaluate(f64::INFINITY), 0.75);
}
