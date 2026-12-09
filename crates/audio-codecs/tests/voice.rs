// SPDX-License-Identifier: GPL-3.0-or-later

//! The modulator, filter and interpolation vectors of `tests/voice_oracle.py`.

use xenora_audio_codecs::midi::{self, EventKind};
use xenora_audio_codecs::sf2;
use xenora_audio_codecs::synth::Synth;

const RATE: u32 = 4000;
const VOICE: &[u8] = include_bytes!("vectors/voice.sf2");
const OPEN: &[u8] = include_bytes!("vectors/voice_open.sf2");
const MIDI: &[u8] = include_bytes!("vectors/voice.mid");
const VOICE_TXT: &str = include_str!("vectors/voice.txt");
const OPEN_TXT: &str = include_str!("vectors/voice_open.txt");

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

fn render_with_cc1(bank: &[u8], cc1: Option<u8>) -> Vec<i16> {
    let font = sf2::SoundFont::parse(bank).expect("a SoundFont");
    let smf = midi::parse(MIDI).expect("a MIDI file");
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
        if matches!(event.kind, EventKind::Control { controller: 1, .. }) && cc1.is_none() {
            continue;
        }
        synth.apply(&event.kind);
    }
    out.extend(synth.render(usize::try_from(RATE / 2).unwrap_or(0)));
    out
}

#[test]
fn the_bank_carries_its_modulators_and_filter() {
    let font = sf2::SoundFont::parse(VOICE).expect("a SoundFont");
    let region = &font.find(0, 0).expect("preset 0 of bank 0").regions[0];
    assert_eq!(region.filter_fc, 6000.0);
    assert_eq!(region.filter_q, 100.0);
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
    let rendered = render_with_cc1(VOICE, Some(127));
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
    let modulated = render_with_cc1(VOICE, Some(127));
    let plain = render_with_cc1(VOICE, None);
    let peak = modulated
        .iter()
        .zip(&plain)
        .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
        .max()
        .unwrap_or(0);
    assert!(peak > 100, "the CC1 modulator changed only {peak} LSB");
}

#[test]
fn ignoring_the_filter_changes_the_voice() {
    let closed = render_with_cc1(VOICE, Some(127));
    let open = render_with_cc1(OPEN, Some(127));
    compare(&open, &expected(OPEN_TXT));
    let peak = closed
        .iter()
        .zip(&open)
        .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
        .max()
        .unwrap_or(0);
    assert!(peak > 100, "the filter changed only {peak} LSB");
}
