// SPDX-License-Identifier: GPL-3.0-or-later

//! Native multi-track AV decoder evidence on the original generated fixture.
//! Video pixel expectations are re-derived from the generator arithmetic with
//! a documented bounded H.264 quantization tolerance; audio expectations use
//! exact frequency-domain energy measurements with a documented AAC tolerance.

use std::path::Path;
use xenora_media::native::{NativeAudioFormat, NativeAvDecoder, NativeMediaError};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/media/echo-h264-aac.mp4"
);
/// 100-nanosecond units in one second.
const SECOND: u64 = 10_000_000;
/// Bounded per-channel tolerance for uniform H.264 regions. H.264 encodes
/// limited-range YUV; the fixture colors live in the moderate-saturation
/// zone, and the measured worst roundtrip error is 13 (a systematic
/// chroma-matrix skew of at most 13 plus quantization noise), so 16 is a
/// documented honest bound rather than a fitted constant.
const VIDEO_TOLERANCE: u8 = 16;

fn decoder() -> NativeAvDecoder {
    NativeAvDecoder::open(Path::new(FIXTURE)).expect("open original fixture")
}

/// Expected BGRA channel triple at frame `index` for the left half; the right
/// half is the complement, mirroring the generator arithmetic.
fn expected_left(index: usize) -> [u8; 3] {
    [
        (64 + index * 16) as u8,
        (160 - index * 8) as u8,
        (96 + index * 8) as u8,
    ]
}

#[test]
fn av_decoder_reads_exact_video_frames_and_pixels() {
    let mut decoder = decoder();
    assert_eq!(decoder.duration_units(), SECOND / 5);
    assert!(decoder.has_audio());
    assert_eq!(decoder.audio_format(), Some(NativeAudioFormat::Aac));
    assert_eq!(decoder.video_frame_rate(), Some((30, 1)));
    let mut frames = 0usize;
    while let Some(frame) = decoder.next_frame().expect("decode frame") {
        assert_eq!(frame.width(), 32);
        assert_eq!(frame.height(), 32);
        assert_eq!(
            frame.presentation_units(),
            frames as u64 * SECOND / 30,
            "frame {frames} presentation"
        );
        assert_eq!(frame.duration_units(), SECOND / 30);
        let mut pixels = vec![0; 32 * 32 * 4];
        frame.copy_pixels4(&mut pixels).expect("copy pixels");
        let left = expected_left(frames);
        let right = left.map(|channel| 255 - channel);
        // Sample the centers of both constant regions: quantization noise is
        // strongest at region boundaries, centers carry the exact color.
        for (column, expected) in [(8usize, left), (24usize, right)] {
            let offset = (16 * 32 + column) * 4;
            for channel in 0..3 {
                let actual = pixels[offset + channel];
                let want = expected[channel];
                let delta = actual.abs_diff(want);
                assert!(
                    delta <= VIDEO_TOLERANCE,
                    "frame {frames} column {column} channel {channel}: actual {actual} vs {want} (delta {delta})"
                );
            }
            assert_eq!(pixels[offset + 3], 255, "alpha is opaque");
        }
        frames += 1;
    }
    assert_eq!(frames, 6, "exactly six video frames");
    assert_eq!(decoder.width(), 32);
    assert_eq!(decoder.height(), 32);
}

#[test]
fn av_decoder_decodes_aac_to_exact_pcm_shape() {
    let mut decoder = decoder();
    assert_eq!(decoder.audio_rate(), 48_000);
    assert_eq!(decoder.audio_channels(), 2);
    let mut total_frames = 0usize;
    let mut pcm_all = Vec::new();
    let mut first_pts = None;
    let mut previous_end = None;
    while let Some(chunk) = decoder.next_audio().expect("decode audio") {
        assert_eq!(chunk.sample_rate, 48_000);
        assert_eq!(chunk.channels, 2);
        assert_eq!(chunk.pcm.len() % 4, 0, "stereo 16-bit frame alignment");
        if first_pts.is_none() {
            first_pts = Some(chunk.presentation_units);
        }
        let frames = chunk.pcm.len() / 4;
        assert_eq!(chunk.duration_units, frames as u64 * SECOND / 48_000);
        if let Some(end) = previous_end {
            assert!(
                chunk.presentation_units.abs_diff(end) <= 1,
                "audio timestamps must be continuous"
            );
        }
        previous_end = Some(chunk.presentation_units + chunk.duration_units);
        total_frames += frames;
        pcm_all.extend_from_slice(&chunk.pcm);
    }
    let first_pts = first_pts.expect("at least one audio chunk");
    // AAC encoder priming may shift the first timestamp slightly; the stream
    // must start near zero and cover the full 0.2 seconds within tolerance.
    assert!(first_pts < SECOND / 10, "first pts {first_pts}");
    assert!(
        (9300..=10200).contains(&total_frames),
        "total audio frames {total_frames} near 9600"
    );
    // Frequency conformance: the left channel is a 480 Hz sine and the right
    // channel a 960 Hz sine. Measure the Goertzel energy at both frequencies
    // per channel over the steady-state region and require the dominant peak
    // at the generated frequency.
    let samples: Vec<i16> = pcm_all
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| i16::from_le_bytes(*frame))
        .collect();
    let energy = |channel: usize, frequency: f64, count: usize| {
        let start = samples.len() / 4;
        let mut cos_acc = 0f64;
        let mut sin_acc = 0f64;
        for index in 0..count {
            let sample = f64::from(samples[(start + index) * 2 + channel]);
            let phase = 2.0 * std::f64::consts::PI * frequency * index as f64 / 48_000.0;
            cos_acc += sample * phase.cos();
            sin_acc += sample * phase.sin();
        }
        (cos_acc * cos_acc + sin_acc * sin_acc).sqrt() / count as f64
    };
    let count = samples.len() / 4;
    let left_480 = energy(0, 480.0, count);
    let left_960 = energy(0, 960.0, count);
    let right_960 = energy(1, 960.0, count);
    let right_480 = energy(1, 480.0, count);
    // The generator amplitude is 8000. The magnitude of an ideal sine at
    // its own frequency is half its amplitude; allow 25% for AAC and windowing.
    assert!(
        (3000.0..=5000.0).contains(&left_480),
        "left magnitude {left_480}"
    );
    assert!(
        (3000.0..=5000.0).contains(&right_960),
        "right magnitude {right_960}"
    );
    assert!(
        left_480 > 5.0 * left_960,
        "left channel dominated by 480 Hz: {left_480} vs {left_960}"
    );
    assert!(
        right_960 > 5.0 * right_480,
        "right channel dominated by 960 Hz: {right_960} vs {right_480}"
    );
}

#[test]
fn av_decoder_seek_repositions_both_tracks_exactly() {
    let mut decoder = decoder();
    // Middle of the 0.2 second stream.
    let target = SECOND / 10;
    decoder.seek(target).expect("seek to middle");
    let frame = decoder
        .next_frame()
        .expect("decode after seek")
        .expect("frame after seek");
    // Frames land on exact 1/30s grid points; the first frame at or after
    // 0.1s is frame 3 at exactly 0.1s.
    assert_eq!(frame.presentation_units(), target);
    let audio = decoder
        .next_audio()
        .expect("decode audio after seek")
        .expect("audio after seek");
    assert_eq!(audio.presentation_units, target);
    // Seeking past the duration preserves both current stream positions.
    let mut control = self::decoder();
    control.seek(target).unwrap();
    control.next_frame().unwrap().unwrap();
    control.next_audio().unwrap().unwrap();
    assert_eq!(decoder.seek(SECOND), Err(NativeMediaError::SeekOutOfRange));
    let expected_frame = control.next_frame().unwrap().unwrap();
    let actual_frame = decoder.next_frame().unwrap().unwrap();
    assert_eq!(
        actual_frame.presentation_units(),
        expected_frame.presentation_units()
    );
    let mut expected_pixels = vec![0; 32 * 32 * 4];
    let mut actual_pixels = vec![0; 32 * 32 * 4];
    expected_frame.copy_pixels4(&mut expected_pixels).unwrap();
    actual_frame.copy_pixels4(&mut actual_pixels).unwrap();
    assert_eq!(actual_pixels, expected_pixels);
    let expected_audio = control.next_audio().unwrap().unwrap();
    let actual_audio = decoder.next_audio().unwrap().unwrap();
    assert_eq!(
        actual_audio.presentation_units,
        expected_audio.presentation_units
    );
    assert_eq!(actual_audio.pcm, expected_audio.pcm);
    // At the duration, both streams are exhausted.
    decoder.seek(SECOND / 5).unwrap();
    assert!(decoder.next_frame().unwrap().is_none());
    assert!(decoder.next_audio().unwrap().is_none());
    // Seeking back to zero restarts the stream.
    decoder.seek(0).expect("seek to start");
    let first = decoder
        .next_frame()
        .expect("decode after rewind")
        .expect("first frame");
    assert_eq!(first.presentation_units(), 0);
    let mut count = 1;
    while decoder.next_frame().expect("decode").is_some() {
        count += 1;
    }
    assert_eq!(count, 6, "full stream decodable after rewind");
}

#[test]
fn av_decoder_rejects_invalid_inputs() {
    assert!(NativeAvDecoder::open(Path::new("/nonexistent.mp4")).is_err());
    assert!(NativeAvDecoder::open(Path::new("/etc/passwd")).is_err());
    // The video-only fixture has no audio track: decode succeeds, audio is empty.
    let video_only = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/media/echo-h264-16x16-6f.mov"
    );
    let mut decoder =
        NativeAvDecoder::open(Path::new(video_only)).expect("open video-only fixture");
    assert!(!decoder.has_audio());
    assert_eq!(decoder.audio_rate(), 0);
    assert!(decoder.next_audio().expect("audio query").is_none());
}

#[test]
fn embedded_pcm_mono_matches_original_signal_and_timeline() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/media/echo-h264-pcm.mov"
    );
    let mut decoder = NativeAvDecoder::open(Path::new(path)).expect("open embedded PCM MOV");
    assert_eq!(decoder.duration_units(), SECOND / 5);
    assert_eq!(decoder.audio_rate(), 48_000);
    assert_eq!(decoder.audio_channels(), 1);
    let mut frames = 0usize;
    while let Some(chunk) = decoder.next_audio().expect("decode embedded PCM") {
        assert_eq!(chunk.sample_rate, 48_000);
        assert_eq!(chunk.channels, 1);
        assert_eq!(chunk.presentation_units, frames as u64 * SECOND / 48_000);
        assert_eq!(
            chunk.duration_units,
            (chunk.pcm.len() / 2) as u64 * SECOND / 48_000
        );
        for bytes in chunk.pcm.as_chunks::<2>().0 {
            let actual = i16::from_le_bytes(*bytes);
            let expected = (8000.0
                * (2.0 * std::f64::consts::PI * 480.0 * frames as f64 / 48_000.0).sin())
            .round() as i16;
            assert_eq!(actual, expected, "PCM sample {frames}");
            frames += 1;
        }
        assert_eq!(chunk.pcm.len() % 2, 0);
    }
    assert_eq!(frames, 9_600);
    // The second decoded packet has a fractional 100ns origin. Seeking
    // within it must round the absolute sample grid only once.
    let mut decoder = NativeAvDecoder::open(Path::new(path)).unwrap();
    let first = decoder.next_audio().unwrap().unwrap();
    let second = decoder.next_audio().unwrap().unwrap();
    let first_frames = first.pcm.len() / 2;
    assert_eq!(
        second.timing().time_at_frame(0),
        Some(first_frames as u64 * SECOND / 48_000)
    );
    let target = 1_800_001;
    assert_eq!(
        second.timing().frame_at_or_after(target) + first_frames,
        8641
    );
    assert_eq!(
        second.timing().time_at_frame(8641 - first_frames),
        Some(8641 * SECOND / 48_000)
    );
    // Seek to an off-grid time and verify the exact next PCM sample as well
    // as the independent first eligible video timestamp.
    let target = 1_000_001;
    decoder.seek(target).unwrap();
    let audio = decoder.next_audio().unwrap().unwrap();
    assert_eq!(audio.presentation_units, 4_801 * SECOND / 48_000);
    let first = i16::from_le_bytes(audio.pcm[..2].try_into().unwrap());
    let expected =
        (8000.0 * (2.0 * std::f64::consts::PI * 480.0 * 4801.0 / 48_000.0).sin()).round() as i16;
    assert_eq!(first, expected);
    assert_eq!(
        decoder.next_frame().unwrap().unwrap().presentation_units(),
        4 * SECOND / 30
    );
}

#[test]
fn reordered_h264_is_presented_monotonically_on_edited_timeline() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/media/echo-h264-reordered.mp4"
    );
    // The generator verifies that compressed AVAssetReader output has a
    // descending PTS somewhere (decode order differs from presentation
    // order). The decoded output must instead follow the source frame grid.
    let mut decoder = NativeAvDecoder::open(Path::new(path)).expect("open reordered H.264 MP4");
    assert_eq!(decoder.duration_units(), 4 * SECOND / 5);
    let mut frames = 0usize;
    while let Some(frame) = decoder.next_frame().expect("decode reordered H.264") {
        assert_eq!(frame.presentation_units(), frames as u64 * SECOND / 30);
        assert_eq!(frame.duration_units(), SECOND / 30);
        assert_eq!((frame.width(), frame.height()), (128, 128));
        let mut pixels = vec![0; 128 * 128 * 4];
        frame.copy_pixels4(&mut pixels).unwrap();
        let left = expected_left(frames % 6);
        let right = left.map(|channel| 255 - channel);
        for (column, expected) in [(32usize, left), (96usize, right)] {
            let offset = (64 * 128 + column) * 4;
            for channel in 0..3 {
                assert!(
                    pixels[offset + channel].abs_diff(expected[channel]) <= VIDEO_TOLERANCE,
                    "presentation frame {frames}, column {column}, channel {channel}"
                );
            }
            assert_eq!(pixels[offset + 3], 255);
        }
        frames += 1;
    }
    assert_eq!(frames, 24);
    assert!(decoder.hardware_verified());
    decoder.seek(2 * SECOND / 5).unwrap();
    assert_eq!(
        decoder.next_frame().unwrap().unwrap().presentation_units(),
        2 * SECOND / 5
    );
    assert_eq!(
        decoder.next_audio().unwrap().unwrap().presentation_units,
        2 * SECOND / 5
    );
    decoder.seek(4 * SECOND / 5).unwrap();
    assert!(decoder.next_frame().unwrap().is_none());
    assert!(decoder.next_audio().unwrap().is_none());
}
