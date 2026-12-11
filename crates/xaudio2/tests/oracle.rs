// SPDX-License-Identifier: GPL-3.0-or-later

//! Parity with the independent Python oracle of x3daudio_oracle.py, plus
//! deterministic corruption fuzzing of the codec and the spatial engine.

use xenora_xaudio2::format::{SampleFormat, WaveFormat};
use xenora_xaudio2::x3daudio::{
    CurvePoint, DspSettings, Emitter, HANDLE_BYTESIZE, Instance, Listener, Vector, calculate,
    calculate_flags as flag,
};

const VECTORS: &str = include_str!("oracle_vectors.txt");

fn vector(name: &str) -> Vec<f64> {
    for line in VECTORS.lines() {
        if let Some(rest) = line.strip_prefix(name) {
            return rest
                .split_whitespace()
                .map(|value| value.parse().expect("oracle number"))
                .collect();
        }
    }
    panic!("missing oracle vector {name}");
}

fn vector_hex(name: &str) -> Vec<u8> {
    for line in VECTORS.lines() {
        if let Some(rest) = line.strip_prefix(name) {
            let hex: String = rest.split_whitespace().collect();
            return (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                .collect();
        }
    }
    panic!("missing oracle vector {name}");
}

fn ima_format(channels: u16, samples_per_block: u16) -> WaveFormat {
    let words = u32::from(samples_per_block - 1).div_ceil(8);
    let align = (4 * u32::from(channels) + 4 * u32::from(channels) * words) as u16;
    WaveFormat {
        format: SampleFormat::ImaAdpcm { samples_per_block },
        channels,
        sample_rate: 48_000,
        block_align: align,
    }
}

fn close(actual: f32, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (f64::from(actual) - expected).abs() <= tolerance,
        "{what}: actual {actual} versus oracle {expected}"
    );
}

#[test]
fn ima_adpcm_mono_matches_the_oracle() {
    let frames = 41;
    let format = ima_format(1, frames as u16);
    let block = vector_hex("ima_mono_block ");
    assert_eq!(block.len(), usize::from(format.block_align));
    let decoded = format.decode_block(&block).expect("decodable block");
    let expected = vector("ima_mono_expected ");
    assert_eq!(decoded.len(), expected.len());
    for (index, (actual, expected)) in decoded.iter().zip(&expected).enumerate() {
        close(*actual, *expected, 1e-6, &format!("mono sample {index}"));
    }
}

#[test]
fn ima_adpcm_stereo_matches_the_oracle() {
    let frames = 33;
    let format = ima_format(2, frames as u16);
    let block = vector_hex("ima_stereo_block ");
    assert_eq!(block.len(), usize::from(format.block_align));
    let decoded = format.decode_block(&block).expect("decodable block");
    let expected = vector("ima_stereo_expected ");
    assert_eq!(decoded.len(), expected.len());
    for (index, (actual, expected)) in decoded.iter().zip(&expected).enumerate() {
        close(*actual, *expected, 1e-6, &format!("stereo sample {index}"));
    }
}

fn listener() -> Listener {
    Listener {
        orient_front: Vector {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        },
        orient_top: Vector {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        },
        position: Vector::default(),
        velocity: Vector::default(),
        cone: None,
    }
}

fn mono_emitter(x: f32, z: f32) -> Emitter {
    Emitter {
        cone: None,
        orient_front: Vector {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        },
        orient_top: Vector {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        },
        position: Vector { x, y: 0.0, z },
        velocity: Vector::default(),
        inner_radius: 0.0,
        inner_radius_angle: 0.0,
        channel_count: 1,
        channel_radius: 0.0,
        channel_azimuths: None,
        volume_curve: None,
        lfe_curve: None,
        lpf_direct_curve: None,
        lpf_reverb_curve: None,
        reverb_curve: None,
        curve_distance_scaler: 1.0,
        doppler_scaler: 1.0,
    }
}

fn run_matrix(
    mask: u32,
    emitter: &Emitter,
    dst_channels: u32,
    flags: u32,
) -> (Vec<f32>, DspSettingsOwned) {
    let instance = Instance::new(mask, 343.5).expect("valid instance");
    let mut matrix = vec![0.0f32; (dst_channels * emitter.channel_count) as usize];
    let mut delays = vec![0.0f32; dst_channels as usize];
    let mut settings = DspSettings {
        matrix: Some(&mut matrix),
        delays: Some(&mut delays),
        src_channel_count: emitter.channel_count,
        dst_channel_count: dst_channels,
        lpf_direct_coefficient: 0.0,
        lpf_reverb_coefficient: 0.0,
        reverb_level: 0.0,
        doppler_factor: 1.0,
        emitter_to_listener_angle: 0.0,
        emitter_to_listener_distance: 0.0,
        emitter_velocity_component: 0.0,
        listener_velocity_component: 0.0,
    };
    calculate(&instance, &listener(), emitter, flags, &mut settings).expect("valid calculation");
    let owned = DspSettingsOwned {
        lpf_direct_coefficient: settings.lpf_direct_coefficient,
        reverb_level: settings.reverb_level,
        doppler_factor: settings.doppler_factor,
        distance: settings.emitter_to_listener_distance,
        angle: settings.emitter_to_listener_angle,
    };
    (matrix, owned)
}

#[allow(dead_code)] // the scalar snapshot is complete even where tests assert a subset
struct DspSettingsOwned {
    lpf_direct_coefficient: f32,
    reverb_level: f32,
    doppler_factor: f32,
    distance: f32,
    angle: f32,
}

fn check_row(name: &str, mask: u32, x: f32, z: f32, dst_channels: u32) {
    let emitter = mono_emitter(x, z);
    let (matrix, _) = run_matrix(mask, &emitter, dst_channels, flag::MATRIX);
    let expected = vector(&format!("{name} "));
    assert_eq!(matrix.len(), expected.len(), "{name} matrix size");
    for (index, (actual, expected)) in matrix.iter().zip(&expected).enumerate() {
        close(
            *actual,
            *expected,
            1e-4,
            &format!("{name} coefficient {index}"),
        );
    }
}

#[test]
fn stereo_panning_matches_the_oracle() {
    check_row("stereo_front", 0x3, 0.0, 2.0, 2);
    check_row("stereo_left", 0x3, -2.0, 0.5, 2);
    check_row("stereo_right", 0x3, 2.0, 0.5, 2);
    check_row("stereo_rear", 0x3, 0.0, -2.0, 2);
}

#[test]
fn surround_panning_matches_the_oracle() {
    check_row("surround_front", 0x3f, 0.0, 2.0, 6);
    check_row("surround_left", 0x3f, -2.0, 0.0, 6);
    check_row("surround_rear", 0x3f, 0.0, -2.0, 6);
}

#[test]
fn distance_curve_matches_the_oracle() {
    let curve = vec![
        CurvePoint {
            distance: 0.0,
            setting: 1.0,
        },
        CurvePoint {
            distance: 0.25,
            setting: 0.8,
        },
        CurvePoint {
            distance: 0.5,
            setting: 0.4,
        },
        CurvePoint {
            distance: 1.0,
            setting: 0.1,
        },
    ];
    let expected = vector("curve_values ");
    // The oracle samples normalized distances 0.0, 0.1, 0.25, 0.4, 0.5, 0.75,
    // 1.0 and 2.0 at a scaler of one meter per normalized unit.
    for (index, meters) in [0.0f32, 0.1, 0.25, 0.4, 0.5, 0.75, 1.0, 2.0]
        .iter()
        .enumerate()
    {
        let mut emitter = mono_emitter(0.0, (*meters).max(1e-3));
        // Use the exact distance along z; normalized distance = meters.
        emitter.position.z = *meters;
        emitter.volume_curve = Some(curve.clone());
        let (matrix, _) = run_matrix(0x4, &emitter, 1, flag::MATRIX);
        let coefficient = matrix[0];
        // Evaluate against the oracle through the volume-modulated coefficient.
        // At normalized distance 2.0 the last point of the curve holds.
        close(
            coefficient,
            expected[index],
            1e-4,
            &format!("curve distance {meters}"),
        );
    }
}

#[test]
fn doppler_matches_the_oracle() {
    // Emitter approaching the listener at one hundred units per second.
    let mut emitter = mono_emitter(0.0, 10.0);
    emitter.velocity = Vector {
        x: 0.0,
        y: 0.0,
        z: -100.0,
    };
    let (_, settings) = run_matrix(0x4, &emitter, 1, flag::DOPPLER);
    close(
        settings.doppler_factor,
        vector("doppler_approach ")[0],
        1e-4,
        "approaching doppler",
    );

    emitter.velocity = Vector {
        x: 0.0,
        y: 0.0,
        z: 100.0,
    };
    let (_, settings) = run_matrix(0x4, &emitter, 1, flag::DOPPLER);
    close(
        settings.doppler_factor,
        vector("doppler_recede ")[0],
        1e-4,
        "receding doppler",
    );

    // Listener moving toward the emitter: the emitter is ahead at +z, so the
    // listener velocity toward it is +z.
    let mut approaching = listener();
    approaching.velocity = Vector {
        x: 0.0,
        y: 0.0,
        z: 100.0,
    };
    let instance = Instance::new(0x4, 343.5).expect("valid");
    let emitter = mono_emitter(0.0, 10.0);
    let mut matrix = [0.0f32; 1];
    let mut delays = [0.0f32; 1];
    let mut settings = DspSettings {
        matrix: Some(&mut matrix),
        delays: Some(&mut delays),
        src_channel_count: 1,
        dst_channel_count: 1,
        lpf_direct_coefficient: 0.0,
        lpf_reverb_coefficient: 0.0,
        reverb_level: 0.0,
        doppler_factor: 1.0,
        emitter_to_listener_angle: 0.0,
        emitter_to_listener_distance: 0.0,
        emitter_velocity_component: 0.0,
        listener_velocity_component: 0.0,
    };
    calculate(
        &instance,
        &approaching,
        &emitter,
        flag::DOPPLER,
        &mut settings,
    )
    .expect("valid");
    close(
        settings.doppler_factor,
        vector("doppler_listener ")[0],
        1e-4,
        "listener doppler",
    );
}

#[test]
fn the_instance_handle_round_trips() {
    let instance = Instance::new(0x3f, 343.5).expect("valid");
    let bytes = instance.encode();
    assert_eq!(bytes.len(), HANDLE_BYTESIZE);
    let decoded = Instance::decode(&bytes).expect("canonical");
    assert_eq!(decoded, instance);
    let mut damaged = bytes;
    damaged[8] = 1;
    assert!(Instance::decode(&damaged).is_err());
}

#[test]
fn invalid_input_is_refused_without_nan() {
    let instance = Instance::new(0x3, 343.5).expect("valid");
    // Zero orientation vector.
    let mut damaged = listener();
    damaged.orient_front = Vector::default();
    let emitter = mono_emitter(0.0, 2.0);
    let mut matrix = [0.0f32; 2];
    let mut delays = [0.0f32; 2];
    let failed = {
        let mut settings = DspSettings {
            matrix: Some(&mut matrix),
            delays: Some(&mut delays),
            src_channel_count: 1,
            dst_channel_count: 2,
            lpf_direct_coefficient: 0.0,
            lpf_reverb_coefficient: 0.0,
            reverb_level: 0.0,
            doppler_factor: 1.0,
            emitter_to_listener_angle: 0.0,
            emitter_to_listener_distance: 0.0,
            emitter_velocity_component: 0.0,
            listener_velocity_component: 0.0,
        };
        calculate(&instance, &damaged, &emitter, flag::MATRIX, &mut settings).is_err()
    };
    assert!(failed);
    assert!(matrix.iter().all(|value| *value == 0.0));

    // Non-monotone curve distances.
    let mut emitter = mono_emitter(0.0, 2.0);
    emitter.volume_curve = Some(vec![
        CurvePoint {
            distance: 0.0,
            setting: 1.0,
        },
        CurvePoint {
            distance: 0.5,
            setting: 1.0,
        },
        CurvePoint {
            distance: 0.25,
            setting: 0.5,
        },
        CurvePoint {
            distance: 1.0,
            setting: 0.0,
        },
    ]);
    let mut matrix2 = [0.0f32; 2];
    let mut delays2 = [0.0f32; 2];
    let mut settings2 = DspSettings {
        matrix: Some(&mut matrix2),
        delays: Some(&mut delays2),
        src_channel_count: 1,
        dst_channel_count: 2,
        lpf_direct_coefficient: 0.0,
        lpf_reverb_coefficient: 0.0,
        reverb_level: 0.0,
        doppler_factor: 1.0,
        emitter_to_listener_angle: 0.0,
        emitter_to_listener_distance: 0.0,
        emitter_velocity_component: 0.0,
        listener_velocity_component: 0.0,
    };
    assert!(
        calculate(
            &instance,
            &listener(),
            &emitter,
            flag::MATRIX,
            &mut settings2
        )
        .is_err()
    );

    // A negative speed of sound cannot initialize.
    assert!(Instance::new(0x3, -1.0).is_err());
    assert!(Instance::new(0x3, f32::NAN).is_err());
    assert!(Instance::new(0xffff, 343.5).is_err());
}

#[test]
fn deterministic_adpcm_corruption_never_panics() {
    let format = ima_format(2, 505);
    let mut state = 0x243f_6a88u32;
    let mut random = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as u8
    };
    for _ in 0..256 {
        let mut block = vec![0u8; usize::from(format.block_align)];
        for byte in block.iter_mut() {
            *byte = random();
        }
        // Truncations and full blocks alike must decode or fail cleanly.
        let cut = (random() as usize) % (block.len() + 1);
        let _ = format.decode_block(&block[..cut]);
        let _ = format.decode_block(&block);
    }
}

#[test]
fn truncated_terminal_block_pads_with_silence() {
    let frames = 33;
    let format = ima_format(1, frames as u16);
    let block = vector_hex("ima_mono_block ");
    let mono = ima_format(1, 41);
    assert_eq!(block.len(), usize::from(mono.block_align));
    // A header-only block decodes the predictor then pads silence.
    let header = format.decode_block(&block[..4]).expect("header-only");
    assert_eq!(header.len(), frames);
    assert!(header[1..].iter().all(|sample| *sample == 0.0));
}

#[test]
fn invalid_step_index_is_refused() {
    let format = ima_format(1, 41);
    let mut block = vector_hex("ima_mono_block ");
    block[2] = 89;
    assert!(format.decode_block(&block).is_err());
    block[2] = 88;
    assert!(format.decode_block(&block).is_ok());
}
