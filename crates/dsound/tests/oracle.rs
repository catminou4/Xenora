// SPDX-License-Identifier: GPL-3.0-or-later

//! Compare the Rust implementation with the independent Python oracle data.

use xenora_dsound::{Buffer, Effect, Listener, PcmEncoding, PcmFormat, Spatial, riff};

const VECTORS: &str = include_str!("dsound-oracle.txt");

fn vectors(key: &str) -> impl Iterator<Item = Vec<f64>> {
    VECTORS.lines().filter_map(move |line| {
        let (name, values) = line.split_once(' ')?;
        (name == key).then(|| {
            values
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect()
        })
    })
}

fn vector(key: &str) -> Vec<f64> {
    vectors(key).next().unwrap()
}

fn voice(samples: &[f32]) -> Buffer {
    let format = PcmFormat::new(1, 48_000, PcmEncoding::F32).unwrap();
    let mut buffer = Buffer::new(format, samples.len() * 4).unwrap();
    let mut lock = buffer.lock(0, samples.len() * 4).unwrap();
    for (bytes, sample) in lock.first.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
        bytes.copy_from_slice(&sample.to_le_bytes());
    }
    buffer.unlock(lock).unwrap();
    buffer
}

fn near(actual: f32, expected: f64, tolerance: f64) {
    assert!(
        (f64::from(actual) - expected).abs() <= tolerance,
        "{actual} versus {expected}"
    );
}

#[test]
fn python_gains_ring_and_spatial_vectors() {
    for values in vectors("gain") {
        let mut buffer = voice(&[0.5; 4]);
        buffer.set_volume(values[0] as i32).unwrap();
        buffer.set_pan(values[1] as i32).unwrap();
        buffer.play(false);
        let mut frame = [0.0; 2];
        buffer.mix(&mut frame, &Listener::default()).unwrap();
        near(frame[0], values[2], 1e-6);
        near(frame[1], values[3], 1e-6);
    }
    let format = PcmFormat::new(1, 48_000, PcmEncoding::I16).unwrap();
    let mut buffer = Buffer::new(format, 8).unwrap();
    let mut lock = buffer.lock(6, 4).unwrap();
    lock.first.copy_from_slice(&16384_i16.to_le_bytes());
    lock.second.copy_from_slice(&(-16384_i16).to_le_bytes());
    buffer.unlock(lock).unwrap();
    buffer.play(false);
    let mut frames = [0.0; 8];
    buffer.mix(&mut frames, &Listener::default()).unwrap();
    for (frame, expected) in frames.as_chunks::<2>().0.iter().zip(vector("ring")) {
        near(frame[0], expected, 0.0);
        near(frame[1], expected, 0.0);
    }
    let ramp: Vec<_> = (0..64).map(|i| i as f32 / 64.0).collect();
    let mut buffer = voice(&ramp);
    buffer
        .set_spatial(
            Spatial {
                position: [0.0, 0.0, 2.0],
                velocity: [0.0, 0.0, -30.0],
                cone_orientation: [0.0, 0.0, 1.0],
                inside_cone_angle: 90,
                outside_cone_angle: 180,
                cone_outside_volume: -2000,
                ..Spatial::default()
            },
            false,
        )
        .unwrap();
    buffer.play(false);
    let mut frames = [0.0; 16];
    buffer.mix(&mut frames, &Listener::default()).unwrap();
    for (frame, expected) in frames.as_chunks::<2>().0.iter().zip(vector("spatial")) {
        near(frame[0], expected, 1e-6);
        near(frame[1], expected, 1e-6);
    }
    // Check accumulated source frames separately from attenuation.
    assert_eq!(
        buffer.cursors().0,
        (8.0 * vector("doppler")[0]).floor() as usize * 4
    );
}

#[test]
fn python_echo_and_center_frequency_gain() {
    let mut impulse = [0.0; 200];
    impulse[0] = 0.5;
    let mut buffer = voice(&impulse);
    buffer
        .set_effects(vec![Effect::Echo {
            wet_dry_mix: 100.,
            feedback: 50.,
            left_delay: 1.,
            right_delay: 2.,
            pan_delay: false,
        }])
        .unwrap();
    buffer.play(false);
    let mut frames = [0.0; 400];
    buffer.mix(&mut frames, &Listener::default()).unwrap();
    for (i, expected) in vector("echo").into_iter().enumerate() {
        near(frames[(i + 1) * 48 * 2], expected, 1e-6);
    }
    near(frames[96 * 2 + 1], 0.5, 1e-6);

    let eq = vector("eq");
    let signal: Vec<_> = (0..4800)
        .map(|i| (std::f64::consts::TAU * eq[0] * i as f64 / 48_000.0).sin() as f32 * 0.125)
        .collect();
    let mut buffer = voice(&signal);
    buffer
        .set_effects(vec![Effect::ParamEq {
            center: eq[0] as f32,
            bandwidth: eq[1] as f32,
            gain: eq[2] as f32,
        }])
        .unwrap();
    buffer.play(false);
    let mut frames = vec![0.0; signal.len() * 2];
    buffer.mix(&mut frames, &Listener::default()).unwrap();
    // Ignore a fixed 50 ms startup prefix. Remaining samples span exactly
    // fifty cycles, so the RMS amplitude ratio is the specified center gain.
    let in_energy: f64 = signal[2400..].iter().map(|x| f64::from(*x).powi(2)).sum();
    let out_energy: f64 = frames[4800..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| f64::from(x[0]).powi(2))
        .sum();
    assert!(((out_energy / in_energy).sqrt() - eq[3]).abs() < 0.003);
}

#[test]
fn python_riff_fragmented_input() {
    let hex = VECTORS
        .lines()
        .find_map(|line| line.strip_prefix("riff "))
        .unwrap();
    let raw: Vec<u8> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    let offsets: Vec<usize> = vector("riff_offsets")
        .into_iter()
        .map(|x| x as usize)
        .collect();
    let root = riff::chunk_at(&raw, 0, raw.len()).unwrap();
    assert_eq!(root.data, offsets[0]);
    assert_eq!(root.content_start(), offsets[1]);
    let junk = riff::chunk_at(&raw, root.content_start(), root.end).unwrap();
    assert_eq!(junk.data, offsets[2]);
    assert_eq!(junk.end, offsets[3]);
    assert_eq!(junk.padded_end, offsets[4]);
    let data = riff::chunk_at(&raw, junk.padded_end, root.end).unwrap();
    assert_eq!(data.data, offsets[5]);
    assert_eq!(data.end, offsets[6]);
    for end in 1..raw.len() {
        assert!(riff::validate(&raw[..end]).is_err(), "truncation {end}");
    }
    assert!(riff::validate(&raw).is_ok());
}
