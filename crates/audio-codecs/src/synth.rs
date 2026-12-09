// SPDX-License-Identifier: GPL-3.0-or-later

//! A small wavetable synthesiser driven by a SoundFont bank and MIDI events.
//!
//! The design is this project's own and is written down here so that the
//! Python oracle can reproduce it from this text alone:
//!
//! - a voice plays the region sample at its recorded rate, shifted by
//!   `scale` cents per key from the root key plus the region tune, all
//!   relative to the output rate;
//! - samples are read at the nearest pool index, without interpolation, and a
//!   pool sample is the bank's `smpl` value plus its `sm24` byte over 256;
//! - a looping region wraps from the loop end back to the loop start, so the
//!   loop is `loop_end - loop_start` pool samples long;
//! - the volume envelope is linear in amplitude: attack from zero to one, hold
//!   at one, decay to the sustain level, sustain, and release from the level at
//!   the moment of the note off; every stage length is `2^(timecents/1200)`
//!   seconds;
//! - the gain is `10^(-attenuation/200) * (velocity/127)` in amplitude, with
//!   the attenuation in centibels;
//! - panning is equal power with `theta = (pan/500 + 1) * pi / 4`;
//! - the pitch wheel moves by up to two semitones, and a channel on channel 9
//!   plays bank 128.
//!
//! The output is interleaved stereo 16-bit PCM. Voice sums are clamped to the
//! 16-bit range. Every voice advances one pool sample step per output sample.

use crate::CodecError;
use crate::midi::{EventKind, Smf};
use crate::sf2::{Region, SoundFont};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

struct Voice {
    region: Region,
    channel: u8,
    key: u8,
    position: f64,
    step: f64,
    stage: Stage,
    stage_start: u64,
    age: u64,
    release_level: f32,
    attack: f64,
    hold: f64,
    decay: f64,
    release: f64,
    sustain: f32,
    gain: f32,
    left: f32,
    right: f32,
    released: bool,
}

/// A stereo synthesiser.
pub struct Synth {
    sound_font: SoundFont,
    sample_rate: u32,
    voices: Vec<Voice>,
    banks: [u16; 16],
    programs: [u8; 16],
    bend: [u16; 16],
}

fn seconds_of(timecents: f32) -> f64 {
    2f64.powf(f64::from(timecents) / 1200.0)
}

fn centibels_to_gain(centibels: f32) -> f32 {
    10f32.powf(-centibels / 200.0)
}

impl Synth {
    /// Build a synthesiser for a bank and an output rate.
    pub fn new(sound_font: SoundFont, sample_rate: u32) -> Result<Self, CodecError> {
        if !(4000..=768_000).contains(&sample_rate) {
            return Err(CodecError::Unsupported("output sample rate"));
        }
        Ok(Self {
            sound_font,
            sample_rate,
            voices: Vec::new(),
            banks: [0; 16],
            programs: [0; 16],
            bend: [8192; 16],
        })
    }

    /// The bank this synthesiser reads.
    pub fn sound_font(&self) -> &SoundFont {
        &self.sound_font
    }

    /// The number of sounding voices.
    pub fn voices(&self) -> usize {
        self.voices.len()
    }

    /// Select the bank of a channel.
    pub fn bank_select(&mut self, channel: u8, bank: u16) {
        self.banks[usize::from(channel) & 15] = bank;
    }

    /// Select the program of a channel.
    pub fn program_change(&mut self, channel: u8, program: u8) {
        self.programs[usize::from(channel) & 15] = program & 0x7f;
    }

    /// Move the pitch wheel of a channel.
    pub fn pitch_bend(&mut self, channel: u8, value: u16) {
        self.bend[usize::from(channel) & 15] = value.min(16_383);
    }

    /// Apply one MIDI event.
    pub fn apply(&mut self, kind: &EventKind) {
        match kind {
            EventKind::NoteOn {
                channel,
                key,
                velocity,
            } => {
                if *velocity == 0 {
                    self.note_off(*channel, *key);
                } else {
                    self.note_on(*channel, *key, *velocity);
                }
            }
            EventKind::NoteOff { channel, key, .. } => self.note_off(*channel, *key),
            EventKind::Program { channel, program } => self.program_change(*channel, *program),
            EventKind::Control {
                channel,
                controller: 0,
                value,
            } => {
                self.bank_select(*channel, u16::from(*value));
            }
            EventKind::Control {
                channel,
                controller: 32,
                value,
            } => {
                let bank = self.banks[usize::from(*channel) & 15] & 0x7f00;
                self.bank_select(*channel, bank | u16::from(*value));
            }
            EventKind::PitchBend { channel, value } => self.pitch_bend(*channel, *value),
            _ => {}
        }
    }

    /// Start every region of the selected preset that covers this key and
    /// velocity.
    pub fn note_on(&mut self, channel: u8, key: u8, velocity: u8) {
        let channel = channel & 15;
        if velocity == 0 {
            self.note_off(channel, key);
            return;
        }
        let bank = if channel == 9 {
            128
        } else {
            self.banks[usize::from(channel)]
        };
        let program = u16::from(self.programs[usize::from(channel)]);
        let Some(preset) = self.sound_font.find(bank, program) else {
            return;
        };
        let mut started = Vec::new();
        for region in &preset.regions {
            if key < region.key_low || key > region.key_high {
                continue;
            }
            if velocity < region.vel_low || velocity > region.vel_high {
                continue;
            }
            let cents = (f32::from(key) - f32::from(region.root_key)) * region.scale
                + region.tune
                + (f32::from(self.bend[usize::from(channel)]) - 8192.0) * (200.0 / 8192.0);
            let step = f64::from(region.sample_rate) / f64::from(self.sample_rate)
                * 2f64.powf(f64::from(cents) / 1200.0);
            let pan = (region.pan / 500.0).clamp(-1.0, 1.0);
            let theta = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
            started.push(Voice {
                region: region.clone(),
                channel,
                key,
                position: region.start as f64,
                step,
                stage: Stage::Attack,
                stage_start: 0,
                age: 0,
                release_level: 0.0,
                attack: seconds_of(region.attack) * f64::from(self.sample_rate),
                hold: seconds_of(region.hold) * f64::from(self.sample_rate),
                decay: seconds_of(region.decay) * f64::from(self.sample_rate),
                release: seconds_of(region.release) * f64::from(self.sample_rate),
                sustain: centibels_to_gain(region.sustain),
                gain: centibels_to_gain(region.attenuation) * f32::from(velocity) / 127.0,
                left: theta.cos(),
                right: theta.sin(),
                released: false,
            });
        }
        self.voices.extend(started);
    }

    /// Release every voice of this channel and key.
    pub fn note_off(&mut self, channel: u8, key: u8) {
        let channel = channel & 15;
        for voice in &mut self.voices {
            if voice.channel == channel && voice.key == key && !voice.released {
                voice.release_level = voice.level();
                voice.released = true;
                voice.stage = Stage::Release;
                voice.stage_start = voice.age;
            }
        }
    }

    /// Release every voice.
    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            if !voice.released {
                voice.release_level = voice.level();
                voice.released = true;
                voice.stage = Stage::Release;
                voice.stage_start = voice.age;
            }
        }
    }

    /// Render interleaved stereo samples at the output rate.
    pub fn render(&mut self, frames: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(frames * 2);
        let mut kept = Vec::with_capacity(self.voices.len());
        for _ in 0..frames {
            let mut left = 0f32;
            let mut right = 0f32;
            kept.clear();
            for mut voice in self.voices.drain(..) {
                let Some((sample, level)) = step_voice(&mut voice, &self.sound_font) else {
                    continue;
                };
                let amplitude = sample * voice.gain * level;
                left += amplitude * voice.left;
                right += amplitude * voice.right;
                kept.push(voice);
            }
            std::mem::swap(&mut self.voices, &mut kept);
            out.push(to_i16(left));
            out.push(to_i16(right));
        }
        out
    }

    /// Render a whole file, applying every event at its tick.
    pub fn render_smf(&mut self, smf: &Smf) -> Vec<i16> {
        let tempo = smf.tempo_map();
        let mut out = Vec::new();
        let mut now = 0u64;
        for event in smf.merged() {
            let at = crate::midi::samples_at(smf.division, &tempo, event.tick, self.sample_rate);
            if at > now {
                let frames = usize::try_from(at - now).unwrap_or(0);
                out.extend(self.render(frames));
                now = at;
            }
            self.apply(&event.kind);
        }
        out.extend(self.render(usize::try_from(self.sample_rate / 2).unwrap_or(0)));
        out
    }
}

fn to_i16(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

impl Voice {
    /// The amplitude of the envelope at the current age.
    fn level(&self) -> f32 {
        let since = (self.age - self.stage_start) as f64;
        let value = match self.stage {
            Stage::Attack => {
                if self.attack <= 0.0 {
                    1.0
                } else {
                    (since / self.attack).min(1.0)
                }
            }
            Stage::Hold => 1.0,
            Stage::Decay => {
                if self.decay <= 0.0 {
                    f64::from(self.sustain)
                } else {
                    let t = (since / self.decay).min(1.0);
                    (1.0 - t) + t * f64::from(self.sustain)
                }
            }
            Stage::Sustain => f64::from(self.sustain),
            Stage::Release => {
                if self.release <= 0.0 {
                    0.0
                } else {
                    f64::from(self.release_level) * (1.0 - (since / self.release).min(1.0))
                }
            }
        };
        value.clamp(0.0, 1.0) as f32
    }
}

/// Move the envelope stages, read the next sample and advance the position.
fn step_voice(voice: &mut Voice, font: &SoundFont) -> Option<(f32, f32)> {
    if !voice.released {
        let age = voice.age as f64;
        let attack = voice.attack.max(0.0);
        let hold_end = attack + voice.hold.max(0.0);
        let decay_end = hold_end + voice.decay.max(0.0);
        voice.stage = if age < attack {
            Stage::Attack
        } else if age < hold_end {
            Stage::Hold
        } else if age < decay_end {
            Stage::Decay
        } else {
            Stage::Sustain
        };
    } else if voice.stage != Stage::Release {
        voice.release_level = voice.level();
        voice.stage = Stage::Release;
        voice.stage_start = voice.age;
    }
    let level = voice.level();
    if level <= 0.0 && voice.stage == Stage::Release {
        return None;
    }
    let index = voice.position.floor();
    if index < voice.region.start as f64 || index >= voice.region.end as f64 {
        return None;
    }
    let sample = font.sample_value(index as usize) / 32_768.0;
    voice.position += voice.step;
    let looping = voice.region.loop_mode == 1 || (voice.region.loop_mode == 3 && !voice.released);
    if looping && voice.region.loop_end > voice.region.loop_start + 1 {
        let length = (voice.region.loop_end - voice.region.loop_start) as f64;
        while voice.position >= voice.region.loop_end as f64 {
            voice.position -= length;
        }
    }
    voice.age += 1;
    Some((sample, level))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::EventKind;

    #[test]
    fn timecents_and_centibels() {
        assert!((seconds_of(-12000.0) - 0.000_976_562_5).abs() < 1e-9);
        assert!((seconds_of(0.0) - 1.0).abs() < 1e-9);
        assert!((seconds_of(1200.0) - 2.0).abs() < 1e-9);
        assert!((centibels_to_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((centibels_to_gain(200.0) - 0.1).abs() < 1e-6);
        assert!((centibels_to_gain(-200.0) - 10.0).abs() < 1e-4);
    }

    /// A bank with one preset, one instrument, one region and a constant
    /// sample makes the rendered level the envelope and gain alone.
    fn constant_bank(value: i16, loop_mode: u16) -> SoundFont {
        use crate::sf2::{Preset, Region, SampleHeader};
        let region = Region {
            key_low: 0,
            key_high: 127,
            vel_low: 0,
            vel_high: 127,
            sample: 0,
            start: 0,
            end: 64,
            loop_start: 0,
            loop_end: 64,
            loop_mode,
            root_key: 60,
            sample_rate: 48_000,
            tune: 0.0,
            scale: 100.0,
            attenuation: 0.0,
            pan: 0.0,
            attack: -12000.0,
            hold: -12000.0,
            decay: -12000.0,
            sustain: 0.0,
            release: -12000.0,
        };
        SoundFont {
            presets: vec![Preset {
                name: "test".to_string(),
                bank: 0,
                program: 0,
                regions: vec![region],
            }],
            samples: vec![SampleHeader {
                name: "test".to_string(),
                start: 0,
                end: 64,
                loop_start: 0,
                loop_end: 64,
                sample_rate: 48_000,
                root_key: 60,
                correction: 0,
                sample_type: 1,
            }],
            sample_data: vec![value; 64],
            sample_low: vec![0; 64],
        }
    }

    #[test]
    fn constant_sample_follows_the_envelope() {
        let bank = constant_bank(16_384, 1);
        let mut synth = Synth::new(bank, 48_000).expect("synth");
        synth.note_on(0, 60, 127);
        assert_eq!(synth.voices(), 1);
        let pcm = synth.render(480);
        assert!(pcm.len() == 960);
        // Half amplitude sample at full envelope and centre pan.
        let expected = (0.5 * std::f32::consts::FRAC_1_SQRT_2 * 32_767.0).round() as i16;
        let last = pcm[2 * 479];
        assert!(
            (i32::from(last) - i32::from(expected)).abs() <= 2,
            "{last} != {expected}"
        );
        synth.note_off(0, 60);
        let tail = synth.render(48_000);
        assert!(tail[4_000..].iter().all(|sample| sample.abs() < 10));
        assert_eq!(synth.voices(), 0);
    }

    #[test]
    fn note_on_with_zero_velocity_releases() {
        let bank = constant_bank(16_384, 1);
        let mut synth = Synth::new(bank, 48_000).expect("synth");
        synth.apply(&EventKind::NoteOn {
            channel: 0,
            key: 60,
            velocity: 100,
        });
        assert_eq!(synth.voices(), 1);
        synth.apply(&EventKind::NoteOn {
            channel: 0,
            key: 60,
            velocity: 0,
        });
        let _ = synth.render(1000);
        assert_eq!(synth.voices(), 0);
    }
}
