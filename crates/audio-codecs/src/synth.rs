// SPDX-License-Identifier: GPL-3.0-or-later

//! A small wavetable synthesiser driven by a SoundFont bank and MIDI events.
//!
//! The design is this project's own and is written down here so that the
//! Python oracle can reproduce it from this text alone:
//!
//! - a voice plays the region sample at its recorded rate, shifted by `scale`
//!   cents per key from the root key, the region tune, the pitch wheel and the
//!   vibrato low-frequency oscillator (LFO), all relative to the output rate;
//! - samples are read with four-point Catmull-Rom interpolation; a looping
//!   region wraps every neighbour index inside the loop, so the loop has no
//!   click;
//! - the volume envelope is linear in amplitude: attack from zero to one, hold
//!   at one, decay to the sustain level, sustain, and release from the level at
//!   the moment of the note off; every stage length is `2^(timecents/1200)`
//!   seconds;
//! - the gain is `10^(-attenuation/200)` in amplitude, with the attenuation in
//!   centibels after the modulators;
//! - panning is equal power with `theta = (pan/500 + 1) * pi / 4`;
//! - the pitch wheel moves by up to two semitones, and channel 9 plays bank 128;
//! - the low-pass filter is a two-pole RBJ section at
//!   `8.176 * 2^(cents/1200)` Hz, with `Q = 10^(centibels/20)`, a DC gain of
//!   `10^(-centibels/200)` and Q clamped to 25; a cutoff at or above 0.45 of
//!   the output rate bypasses the filter;
//! - modulators: the nine default modulators of the specification, then the
//!   region list, where a region modulator with the same source and
//!   destination replaces the default. A source value is the controller value
//!   in `0..=1`, shaped by its curve (linear `x`, concave
//!   `1 - (1 - x)^2`, convex `x^2`, switch on `x >= 0.5`), flipped by the
//!   direction bit, and made bipolar as `2x - 1`. The amount multiplies that
//!   value and the optional secondary source; transform 2 takes the absolute
//!   value. Destinations 6 (vibrato depth), 8 (filter cutoff), 9 (filter Q),
//!   17 (pan) and 48 (attenuation) are applied; the effect-send destinations
//!   have no bus and do nothing. The default pitch-wheel modulator is replaced
//!   by the two-semitone bend above.
//!
//! The output is interleaved stereo 16-bit PCM. Voice sums are clamped to the
//! 16-bit range.

use crate::CodecError;
use crate::midi::{EventKind, Smf};
use crate::sf2::{Modulator, Region, SoundFont};

const DEST_VIBRATO_DEPTH: u16 = 6;
const DEST_FILTER_CUTOFF: u16 = 8;
const DEST_FILTER_Q: u16 = 9;
const DEST_PAN: u16 = 17;
const DEST_ATTENUATION: u16 = 48;

/// The default modulators of the SoundFont 2.01 specification, sections 8.4.1
/// to 8.4.9. The pitch-wheel row (8.4.10) is modelled by the bend above, and
/// the effect-send rows reach no bus.
const DEFAULT_MODULATORS: [Modulator; 9] = [
    Modulator {
        source: 0x0502,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x0102,
        destination: DEST_FILTER_CUTOFF,
        amount: -2400,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x000d,
        destination: DEST_VIBRATO_DEPTH,
        amount: 50,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x0081,
        destination: DEST_VIBRATO_DEPTH,
        amount: 50,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x0587,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x028a,
        destination: DEST_PAN,
        amount: 1000,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x058b,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x00db,
        destination: 16,
        amount: 200,
        amount_source: 0,
        transform: 0,
    },
    Modulator {
        source: 0x00dd,
        destination: 15,
        amount: 200,
        amount_source: 0,
        transform: 0,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Attack,
    Release,
}

struct Voice {
    region: Region,
    channel: u8,
    key: u8,
    velocity: u8,
    position: f64,
    base_cents: f32,
    vib_phase: f64,
    stage: Stage,
    stage_start: u64,
    age: u64,
    release_level: f32,
    attack: f64,
    release: f64,
    modulators: Vec<Modulator>,
    filter_z1: f32,
    filter_z2: f32,
    released: bool,
}

/// The controls of one MIDI channel.
#[derive(Clone)]
struct Channel {
    controls: [u8; 128],
    pressure: u8,
}

impl Channel {
    fn new() -> Self {
        let mut controls = [0u8; 128];
        controls[7] = 127;
        controls[10] = 64;
        controls[11] = 127;
        Self {
            controls,
            pressure: 0,
        }
    }
}

/// A stereo synthesiser.
pub struct Synth {
    sound_font: SoundFont,
    sample_rate: u32,
    voices: Vec<Voice>,
    banks: [u16; 16],
    programs: [u8; 16],
    bend: [u16; 16],
    channels: [Channel; 16],
}

fn seconds_of(timecents: f32) -> f64 {
    2f64.powf(f64::from(timecents) / 1200.0)
}

fn centibels_to_gain(centibels: f32) -> f32 {
    10f32.powf(-centibels / 200.0)
}

fn cents_to_hz(cents: f32) -> f64 {
    8.176 * 2f64.powf(f64::from(cents) / 1200.0)
}

fn curve(kind: u16, x: f32) -> f32 {
    match kind & 0x3f {
        1 => 1.0 - (1.0 - x) * (1.0 - x),
        2 => x * x,
        3 => {
            if x >= 0.5 {
                1.0
            } else {
                0.0
            }
        }
        _ => x,
    }
}

fn source_value(source: u16, voice: &Voice, channels: &[Channel; 16], bend: &[u16; 16]) -> f32 {
    let index = usize::from((source & 0x7f) as u8);
    let raw = if source & 0x80 != 0 {
        f32::from(channels[usize::from(voice.channel)].controls[index]) / 127.0
    } else {
        match index {
            2 => f32::from(voice.velocity) / 127.0,
            3 => f32::from(voice.key) / 127.0,
            5 | 13 => f32::from(channels[usize::from(voice.channel)].pressure) / 127.0,
            6 => f32::from(bend[usize::from(voice.channel)]) / 16_383.0,
            _ => 0.0,
        }
    };
    let mut value = curve((source >> 10) & 0x3f, raw);
    if source & 0x0100 != 0 {
        value = 1.0 - value;
    }
    if source & 0x0200 != 0 {
        value = 2.0 * value - 1.0;
    }
    value
}

fn contribution(
    modulator: &Modulator,
    voice: &Voice,
    channels: &[Channel; 16],
    bend: &[u16; 16],
) -> f32 {
    let mut value =
        f32::from(modulator.amount) * source_value(modulator.source, voice, channels, bend);
    if modulator.amount_source != 0 {
        value *= source_value(modulator.amount_source, voice, channels, bend);
    }
    if modulator.transform == 2 {
        value = value.abs();
    }
    value
}

fn modulation(destination: u16, voice: &Voice, channels: &[Channel; 16], bend: &[u16; 16]) -> f32 {
    voice
        .modulators
        .iter()
        .filter(|modulator| modulator.destination == destination)
        .map(|modulator| contribution(modulator, voice, channels, bend))
        .sum()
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
            channels: std::array::from_fn(|_| Channel::new()),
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

    /// Set one MIDI controller of a channel.
    pub fn control_change(&mut self, channel: u8, controller: u8, value: u8) {
        self.channels[usize::from(channel) & 15].controls[usize::from(controller & 0x7f)] =
            value & 0x7f;
    }

    /// Set the channel pressure of a channel.
    pub fn channel_pressure(&mut self, channel: u8, pressure: u8) {
        self.channels[usize::from(channel) & 15].pressure = pressure & 0x7f;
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
                controller,
                value,
            } => {
                self.control_change(*channel, *controller, *value);
                if *controller == 0 {
                    self.bank_select(*channel, u16::from(*value));
                } else if *controller == 32 {
                    let bank = self.banks[usize::from(*channel) & 15] & 0x7f00;
                    self.bank_select(*channel, bank | u16::from(*value));
                }
            }
            EventKind::ChannelPressure { channel, pressure } => {
                self.channel_pressure(*channel, *pressure);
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
            let mut modulators = DEFAULT_MODULATORS.to_vec();
            for modulator in &region.modulators {
                match modulators.iter_mut().find(|old| {
                    old.source == modulator.source && old.destination == modulator.destination
                }) {
                    Some(slot) => *slot = *modulator,
                    None => modulators.push(*modulator),
                }
            }
            let cents = (f32::from(key) - f32::from(region.root_key)) * region.scale + region.tune;
            started.push(Voice {
                region: region.clone(),
                channel,
                key,
                velocity,
                position: region.start as f64,
                base_cents: cents,
                vib_phase: 0.0,
                stage: Stage::Attack,
                stage_start: 0,
                age: 0,
                release_level: 0.0,
                attack: seconds_of(region.attack) * f64::from(self.sample_rate),
                release: seconds_of(region.release) * f64::from(self.sample_rate),
                modulators,
                filter_z1: 0.0,
                filter_z2: 0.0,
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
                let level = voice.level();
                if voice.released && level <= 0.0 {
                    continue;
                }
                let attenuation = voice.region.attenuation
                    + modulation(DEST_ATTENUATION, &voice, &self.channels, &self.bend);
                let cutoff = voice.region.filter_fc
                    + modulation(DEST_FILTER_CUTOFF, &voice, &self.channels, &self.bend);
                let resonance = voice.region.filter_q
                    + modulation(DEST_FILTER_Q, &voice, &self.channels, &self.bend);
                let depth =
                    modulation(DEST_VIBRATO_DEPTH, &voice, &self.channels, &self.bend).max(0.0);
                let pan = (voice.region.pan
                    + modulation(DEST_PAN, &voice, &self.channels, &self.bend))
                .clamp(-500.0, 500.0);
                let bend =
                    (f32::from(self.bend[usize::from(voice.channel)]) - 8192.0) * (200.0 / 8192.0);
                let vibrato = depth * vibrato_sine(voice.vib_phase) as f32;
                let cents = voice.base_cents + bend + vibrato;
                let step = f64::from(voice.region.sample_rate) / f64::from(self.sample_rate)
                    * 2f64.powf(f64::from(cents) / 1200.0);
                let Some(sample) = read_sample(&self.sound_font, &voice) else {
                    continue;
                };
                let filtered = match filter(cents_to_hz(cutoff), resonance, self.sample_rate) {
                    Some(filter) => {
                        filter.process(sample, &mut voice.filter_z1, &mut voice.filter_z2)
                    }
                    None => sample,
                };
                let amplitude = filtered * centibels_to_gain(attenuation) * level;
                let theta = (pan / 500.0 + 1.0) * std::f32::consts::FRAC_PI_4;
                left += amplitude * theta.cos();
                right += amplitude * theta.sin();
                voice.position += step;
                let looping =
                    voice.region.loop_mode == 1 || (voice.region.loop_mode == 3 && !voice.released);
                if looping && voice.region.loop_end > voice.region.loop_start + 1 {
                    let length = (voice.region.loop_end - voice.region.loop_start) as f64;
                    while voice.position >= voice.region.loop_end as f64 {
                        voice.position -= length;
                    }
                }
                voice.vib_phase += std::f64::consts::TAU * cents_to_hz(voice.region.vib_rate)
                    / f64::from(self.sample_rate);
                voice.age += 1;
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

fn vibrato_sine(phase: f64) -> f64 {
    phase.sin()
}

fn to_i16(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

fn sample_at(font: &SoundFont, voice: &Voice, index: i64) -> f32 {
    let start = voice.region.start as i64;
    let end = voice.region.end as i64;
    let looping = voice.region.loop_mode == 1 || (voice.region.loop_mode == 3 && !voice.released);
    let index = if looping
        && voice.region.loop_end > voice.region.loop_start + 1
        && (index < voice.region.loop_start as i64 || index >= voice.region.loop_end as i64)
    {
        let first = voice.region.loop_start as i64;
        let length = (voice.region.loop_end - voice.region.loop_start) as i64;
        first + (index - first).rem_euclid(length)
    } else {
        index.clamp(start, (end - 1).max(start))
    };
    font.sample_value(index as usize) / 32_768.0
}

fn read_sample(font: &SoundFont, voice: &Voice) -> Option<f32> {
    let index = voice.position.floor();
    if index < voice.region.start as f64 || index >= voice.region.end as f64 {
        return None;
    }
    let at = index as i64;
    let fraction = (voice.position - index) as f32;
    let p0 = sample_at(font, voice, at - 1);
    let p1 = sample_at(font, voice, at);
    let p2 = sample_at(font, voice, at + 1);
    let p3 = sample_at(font, voice, at + 2);
    let t = fraction;
    Some(
        0.5 * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t),
    )
}

struct Filter {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    gain: f32,
}

/// A two-pole low-pass section, or `None` when the cutoff is at or above 0.45
/// of the sample rate.
fn filter(cutoff_hz: f64, resonance_cb: f32, sample_rate: u32) -> Option<Filter> {
    let rate = f64::from(sample_rate);
    if cutoff_hz >= 0.45 * rate {
        return None;
    }
    let cutoff = cutoff_hz.clamp(20.0, 0.45 * rate);
    let resonance = resonance_cb.clamp(0.0, 240.0);
    let q = 10f32.powf(resonance / 20.0).clamp(0.5, 25.0) as f64;
    let w0 = std::f64::consts::TAU * cutoff / rate;
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = ((1.0 - w0.cos()) / 2.0) / a0;
    let b1 = (1.0 - w0.cos()) / a0;
    Some(Filter {
        b0: b0 as f32,
        b1: b1 as f32,
        b2: b0 as f32,
        a1: ((-2.0 * w0.cos()) / a0) as f32,
        a2: ((1.0 - alpha) / a0) as f32,
        gain: 10f32.powf(-resonance / 200.0),
    })
}

impl Filter {
    fn process(&self, input: f32, z1: &mut f32, z2: &mut f32) -> f32 {
        let value = self.b0 * input + *z1;
        *z1 = self.b1 * input - self.a1 * value + *z2;
        *z2 = self.b2 * input - self.a2 * value;
        value * self.gain
    }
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

    #[test]
    fn curves_and_velocity_attenuation() {
        assert!((curve(0, 0.25) - 0.25).abs() < 1e-6);
        assert!((curve(1, 0.5) - 0.75).abs() < 1e-6);
        assert!((curve(2, 0.5) - 0.25).abs() < 1e-6);
        assert!((curve(3, 0.5) - 1.0).abs() < 1e-6);
        // Velocity 127 and a full controller leave the attenuation at zero.
        let voice = test_voice(127);
        let channels = std::array::from_fn(|_| Channel::new());
        let bend = [8192u16; 16];
        assert!(modulation(DEST_ATTENUATION, &voice, &channels, &bend).abs() < 1e-4);
        let voice = test_voice(64);
        let attenuation = modulation(DEST_ATTENUATION, &voice, &channels, &bend);
        assert!((attenuation - 236.4).abs() < 1.0, "{attenuation}");
    }

    /// A bank with one preset, one instrument, one region and a constant
    /// sample makes the rendered level the envelope and gain alone.
    fn constant_bank(value: i16, loop_mode: u16) -> SoundFont {
        use crate::sf2::{Preset, SampleHeader};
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
            filter_fc: 13500.0,
            filter_q: 0.0,
            vib_rate: 0.0,
            modulators: Vec::new(),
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

    fn test_voice(velocity: u8) -> Voice {
        let bank = constant_bank(16_384, 1);
        let region = bank.presets[0].regions[0].clone();
        Voice {
            region,
            channel: 0,
            key: 60,
            velocity,
            position: 0.0,
            base_cents: 0.0,
            vib_phase: 0.0,
            stage: Stage::Attack,
            stage_start: 0,
            age: 0,
            release_level: 0.0,
            attack: 1.0,
            release: 1.0,
            modulators: DEFAULT_MODULATORS.to_vec(),
            filter_z1: 0.0,
            filter_z2: 0.0,
            released: false,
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
        let theta = (7.874 / 500.0 + 1.0) * std::f64::consts::FRAC_PI_4;
        let expected = (0.5 * theta.cos() * 32_767.0).round() as i16;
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
