// SPDX-License-Identifier: GPL-3.0-or-later
//! Release-mode timing harness for bounded canonical RIFF/WAVE processing.

use std::hint::black_box;
use std::time::Instant;
use xenora_audio_wave::{WaveEncoding, decode_interleaved, encode_interleaved};

fn main() {
    let channels = 2;
    let frames = 48_000;
    let mut samples = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        let phase = frame as f32 / frames as f32;
        samples.push(phase * 0.5 - 0.25);
        samples.push(0.25 - phase * 0.5);
    }

    let iterations = 200;
    let mut encode_ns = Vec::with_capacity(iterations);
    let mut decode_ns = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let bytes = encode_interleaved(black_box(&samples), channels, 48_000, WaveEncoding::Pcm16)
            .expect("valid benchmark input");
        encode_ns.push(start.elapsed().as_nanos());
        let start = Instant::now();
        let decoded = decode_interleaved(black_box(&bytes)).expect("canonical benchmark wave");
        decode_ns.push(start.elapsed().as_nanos());
        black_box(decoded.samples[0]);
    }
    encode_ns.sort_unstable();
    decode_ns.sort_unstable();
    println!(
        "wave-pcm16 stereo 48000-frame encode: median={} us p95={} us",
        encode_ns[iterations / 2] as f64 / 1000.0,
        encode_ns[iterations * 95 / 100] as f64 / 1000.0
    );
    println!(
        "wave-pcm16 stereo 48000-frame decode: median={} us p95={} us",
        decode_ns[iterations / 2] as f64 / 1000.0,
        decode_ns[iterations * 95 / 100] as f64 / 1000.0
    );
}
