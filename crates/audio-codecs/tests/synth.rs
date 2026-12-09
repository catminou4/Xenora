// SPDX-License-Identifier: GPL-3.0-or-later

//! Check the SoundFont reader, the MIDI reader and the synthesiser against the
//! expected PCM that `tests/synth_oracle.py` computes from the same two files
//! with its own parsers.

use xenora_audio_codecs::midi;
use xenora_audio_codecs::sf2;
use xenora_audio_codecs::synth::Synth;

const SOUND_FONT: &[u8] = include_bytes!("vectors/synth.sf2");
const MIDI: &[u8] = include_bytes!("vectors/synth.mid");
const EXPECTED: &str = include_str!("vectors/synth.txt");

fn expected() -> (u32, Vec<i16>) {
    let mut rate = 0u32;
    let mut pcm = Vec::new();
    let mut in_pcm = false;
    for line in EXPECTED.lines() {
        if in_pcm {
            pcm.extend(
                line.split(',')
                    .filter(|value| !value.is_empty())
                    .map(|value| value.parse::<i16>().expect("an expected sample")),
            );
        } else if let Some(value) = line.strip_prefix("rate ") {
            rate = value.parse().expect("a rate");
        } else if line == "pcm" {
            in_pcm = true;
        }
    }
    (rate, pcm)
}

fn peak_and_rms(samples: &[i16]) -> (i32, f64) {
    let mut peak = 0i32;
    let mut total = 0f64;
    for &sample in samples {
        peak = peak.max(i32::from(sample).abs());
        total += f64::from(sample) * f64::from(sample);
    }
    (peak, (total / samples.len().max(1) as f64).sqrt())
}

#[test]
fn reads_the_oracle_bank() {
    let font = sf2::SoundFont::parse(SOUND_FONT).expect("a SoundFont");
    assert_eq!(font.presets.len(), 1);
    let preset = font.find(0, 0).expect("preset 0 of bank 0");
    assert_eq!(preset.regions.len(), 1);
    let region = &preset.regions[0];
    assert_eq!(region.key_low, 0);
    assert_eq!(region.key_high, 127);
    assert_eq!(region.loop_mode, 1);
    assert_eq!(region.root_key, 60);
    assert_eq!(region.loop_start, 32);
    assert_eq!(region.loop_end, 96);
    assert_eq!(font.sample_data.len(), 128);
}

#[test]
fn reads_the_oracle_midi_file() {
    let smf = midi::parse(MIDI).expect("a MIDI file");
    assert_eq!(smf.division, 96);
    let merged = smf.merged();
    assert_eq!(merged.len(), 5);
    assert_eq!(smf.tempo_map()[0].micros_per_quarter, 500_000);
    assert_eq!(
        midi::samples_at(smf.division, &smf.tempo_map(), 48, 4000),
        1000
    );
}

#[test]
fn rendered_pcm_matches_the_python_oracle() {
    let (rate, wanted) = expected();
    assert_eq!(rate, 4000);
    let font = sf2::SoundFont::parse(SOUND_FONT).expect("a SoundFont");
    let smf = midi::parse(MIDI).expect("a MIDI file");
    let mut synth = Synth::new(font, rate).expect("a synthesiser");
    let rendered = synth.render_smf(&smf);
    assert_eq!(
        rendered.len(),
        wanted.len(),
        "length differs from the oracle"
    );
    let mut peak = 0i32;
    let mut total = 0f64;
    for (ours, theirs) in rendered.iter().zip(&wanted) {
        let difference = i32::from(*ours) - i32::from(*theirs);
        peak = peak.max(difference.abs());
        total += f64::from(difference) * f64::from(difference);
    }
    let rms = (total / rendered.len() as f64).sqrt();
    println!("peak difference {peak}, rms difference {rms:.3}");
    assert!(peak <= 2, "peak difference {peak}");
    assert!(rms < 0.5, "rms difference {rms:.3}");
    let (oracle_peak, oracle_rms) = peak_and_rms(&wanted);
    let (our_peak, our_rms) = peak_and_rms(&rendered);
    assert!((our_peak - oracle_peak).abs() <= 2);
    assert!((our_rms - oracle_rms).abs() < 1.0);
}

#[test]
fn refuses_files_that_are_not_midi_or_sound_fonts() {
    assert!(midi::parse(b"RIFF....WAVE").is_err());
    assert!(sf2::SoundFont::parse(b"MThd\0\0\0\x06\0\0\0\x01\0\x60").is_err());
    assert!(sf2::SoundFont::parse(b"").is_err());
}
