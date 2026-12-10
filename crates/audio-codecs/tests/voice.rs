// SPDX-License-Identifier: GPL-3.0-or-later

//! The modulator, filter, interpolation and envelope vectors of
//! `tests/voice_oracle.py`.

use xenora_audio_codecs::midi::{self, EventKind};
use xenora_audio_codecs::sf2;
use xenora_audio_codecs::synth::Synth;

const RATE: u32 = 4000;
const VOICE: &[u8] = include_bytes!("vectors/voice.sf2");
const OPEN: &[u8] = include_bytes!("vectors/voice_open.sf2");
const ENVELOPE: &[u8] = include_bytes!("vectors/voice_env.sf2");
const MIDI: &[u8] = include_bytes!("vectors/voice.mid");
const ENVELOPE_MIDI: &[u8] = include_bytes!("vectors/voice_env.mid");
const VOICE_TXT: &str = include_str!("vectors/voice.txt");
const OPEN_TXT: &str = include_str!("vectors/voice_open.txt");
const ENVELOPE_TXT: &str = include_str!("vectors/voice_env.txt");
const NEAREST_TXT: &str = include_str!("vectors/voice_nearest.txt");
const FILTER_OPEN: &[u8] = include_bytes!("vectors/voice_filter_open.sf2");
const FILTER_OPEN_TXT: &str = include_str!("vectors/voice_filter_open.txt");
const PRESET: &[u8] = include_bytes!("vectors/voice_preset.sf2");
const PRESET_MIDI: &[u8] = include_bytes!("vectors/voice_preset.mid");
const PRESET_TXT: &str = include_str!("vectors/voice_preset.txt");

fn expected(text: &str) -> Vec<i16> {
    let mut pcm = Vec::new();
    let mut in_pcm = false;
    for line in text.lines() {
        if in_pcm {
            pcm.extend(
                line.split(',')
                    .filter(|value| !value.is_empty())
                    .map(|value| value.parse::<i16>().expect("an expected sample")),
            );
        } else if line == "pcm" {
            in_pcm = true;
        }
    }
    pcm
}

fn compare(rendered: &[i16], wanted: &[i16]) {
    assert_eq!(
        rendered.len(),
        wanted.len(),
        "length differs from the oracle"
    );
    let mut peak = 0i32;
    for (ours, theirs) in rendered.iter().zip(wanted) {
        peak = peak.max((i32::from(*ours) - i32::from(*theirs)).abs());
    }
    assert!(
        peak <= 1,
        "peak difference {peak} exceeds one LSB; ours {:?} theirs {:?}",
        &rendered[..rendered.len().min(8)],
        &wanted[..wanted.len().min(8)]
    );
}

fn render(bank: &[u8], midi_file: &[u8], drop_cc1: bool) -> Vec<i16> {
    let font = sf2::SoundFont::parse(bank).expect("a SoundFont");
    let smf = midi::parse(midi_file).expect("a MIDI file");
    let mut synth = Synth::new(font, RATE).expect("a synthesiser");
    let tempo = smf.tempo_map();
    let mut out = Vec::new();
    let mut now = 0u64;
    for event in smf.merged() {
        let at = midi::samples_at(smf.division, &tempo, event.tick, RATE);
        if at > now {
            out.extend(synth.render(usize::try_from(at - now).unwrap_or(0)));
            now = at;
        }
        if drop_cc1 && matches!(event.kind, EventKind::Control { controller: 1, .. }) {
            continue;
        }
        synth.apply(&event.kind);
    }
    out.extend(synth.render(usize::try_from(RATE / 2).unwrap_or(0)));
    out
}

fn difference(a: &[i16], b: &[i16]) -> i32 {
    a.iter()
        .zip(b)
        .map(|(left, right)| (i32::from(*left) - i32::from(*right)).abs())
        .max()
        .unwrap_or(0)
}

#[test]
fn the_bank_carries_its_modulators_filter_and_envelope() {
    let font = sf2::SoundFont::parse(VOICE).expect("a SoundFont");
    let region = &font.find(0, 0).expect("preset 0 of bank 0").regions[0];
    assert_eq!(region.filter_fc, 6000.0);
    assert_eq!(region.filter_q, 100.0);
    assert_eq!(region.delay, -12000.0);
    assert_eq!(region.keynum_to_hold, 0.0);
    assert_eq!(region.keynum_to_decay, 0.0);
    let modulator = region
        .modulators
        .iter()
        .find(|modulator| modulator.source == 0x0081 && modulator.destination == 6)
        .expect("the CC1 vibrato modulator");
    assert_eq!(modulator.amount, 100);
    assert_eq!(modulator.transform, 0);
}

#[test]
fn filtered_modulated_voice_matches_the_oracle() {
    let rendered = render(VOICE, MIDI, false);
    let wanted = expected(VOICE_TXT);
    compare(&rendered, &wanted);
    // The vector must tell interpolation from the nearest sample.
    let nearest: f64 = VOICE_TXT
        .lines()
        .find_map(|line| line.strip_prefix("nearest_peak "))
        .expect("a nearest-sample peak")
        .parse()
        .expect("a number");
    assert!(
        nearest > 2.0,
        "nearest peak {nearest} does not discriminate"
    );
    assert!(
        rendered.iter().any(|sample| sample.abs() > 100),
        "the voice is silent"
    );
}

#[test]
fn ignoring_the_modulator_changes_the_voice() {
    let modulated = render(VOICE, MIDI, false);
    let plain = render(VOICE, MIDI, true);
    let peak = difference(&modulated, &plain);
    assert!(peak > 100, "the CC1 modulator changed only {peak} LSB");
}

#[test]
fn ignoring_the_interpolation_changes_the_voice() {
    let cubic = render(VOICE, MIDI, false);
    let nearest = expected(NEAREST_TXT);
    let peak = difference(&cubic, &nearest);
    assert!(peak > 2, "nearest-sample rendering changed only {peak} LSB");
}

#[test]
fn ignoring_the_default_cc1_modulator_changes_the_voice() {
    let modulated = render(OPEN, MIDI, false);
    compare(&modulated, &expected(OPEN_TXT));
    let plain = render(OPEN, MIDI, true);
    let peak = difference(&modulated, &plain);
    assert!(
        peak > 10,
        "the default CC1->vibrato-depth modulator changed only {peak} LSB"
    );
}

#[test]
fn ignoring_the_filter_changes_the_voice() {
    // Both banks carry the same CC1 modulator; only the filter differs.
    let closed = render(VOICE, MIDI, false);
    let open = render(FILTER_OPEN, MIDI, false);
    compare(&open, &expected(FILTER_OPEN_TXT));
    let peak = difference(&closed, &open);
    assert!(peak > 100, "the filter changed only {peak} LSB");
}

#[test]
fn timed_volume_envelope_matches_the_oracle() {
    let rendered = render(ENVELOPE, ENVELOPE_MIDI, false);
    let wanted = expected(ENVELOPE_TXT);
    compare(&rendered, &wanted);

    // A constant sample makes the left channel follow the envelope directly.
    // Frame 20 is still in the 10 ms delay; 240 is mid-attack (0.504); 640 is
    // in the 99 ms hold; 860 is half-way through the decay to 120 cB; 950 is
    // the sustain (12 dB down); 1100 is 100 frames into the release.
    let level = |frame: usize| i32::from(rendered[2 * frame]);
    assert_eq!(level(20), 0, "the delay is not silent");
    assert!(
        (3300..=3700).contains(&level(240)),
        "mid-attack {}",
        level(240)
    );
    assert!(level(640) > 6500, "the hold level {}", level(640));
    assert!(
        (3100..=3400).contains(&level(860)),
        "the decay level {}",
        level(860)
    );
    assert!(
        (1650..=1850).contains(&level(950)),
        "the sustain level {}",
        level(950)
    );
    assert!(
        (600..=800).contains(&level(1100)),
        "the release level {}",
        level(1100)
    );
    // The release raises the attenuation by 1000 cB over 1260 frames, so the
    // 840 cB from the sustain level to the 960 cB floor needs 1058.4 frames.
    // From the end of that frame the voice is dropped and the PCM is zero.
    let end = 1000 + (((960.0_f64 - 120.0) / 1000.0) * 1260.0).ceil() as usize;
    assert!(rendered[2 * end..].iter().all(|sample| *sample == 0));
}

#[test]
fn preset_modulators_and_envelope_generators_add() {
    let rendered = render(PRESET, PRESET_MIDI, false);
    compare(&rendered, &expected(PRESET_TXT));
}
