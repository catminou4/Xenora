// SPDX-License-Identifier: GPL-3.0-or-later
//! Small repeatable timing harness for spatial coefficient calculation.

use std::hint::black_box;
use std::time::Instant;

use xenora_audio_spatial::{Emitter, Listener, SpeakerLayout, Vector3, calculate_mono};

const ITERATIONS: usize = 10_000;

fn main() {
    let listener = Listener::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::zero(),
        Vector3::zero(),
    )
    .unwrap();
    let emitter = Emitter::new(
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::new(3.0, 0.25, 4.0),
        Vector3::new(0.0, 0.0, 1.0),
        1.0,
        1.0,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let mut matrix = [0.0f32; 8];
    let mut samples = Vec::with_capacity(ITERATIONS);
    for _ in 0..1_000 {
        calculate_mono(
            &listener,
            &emitter,
            SpeakerLayout::Surround7Point1,
            &mut matrix,
        )
        .unwrap();
    }
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        black_box(
            calculate_mono(
                black_box(&listener),
                black_box(&emitter),
                SpeakerLayout::Surround7Point1,
                black_box(&mut matrix),
            )
            .unwrap(),
        );
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "spatial-mono 7.1 coefficients: median={} ns p95={} ns",
        samples[ITERATIONS / 2],
        samples[ITERATIONS * 95 / 100]
    );
}
