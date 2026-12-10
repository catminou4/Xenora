// SPDX-License-Identifier: GPL-3.0-or-later

//! A small wavetable synthesiser driven by a SoundFont bank and MIDI events.
//!
//! The design is this project's own and is written down here so that the
//! Python oracle can reproduce it from this text alone:
//!
//! - a voice plays the region sample at its recorded rate, shifted by `scale`
//!   cents per key from the root key, the region tune, the initial pitch
//!   modulator (the pitch wheel, section 8.4.10) and the vibrato low-frequency
//!   oscillator (LFO), all relative to the output rate;
//! - samples are read with four-point Catmull-Rom interpolation; a looping
//!   region wraps every neighbour index inside the loop, so the loop has no
//!   click;
//! - the volume envelope has six phases: delay at zero gain, a linear
//!   amplitude attack, hold at full gain, a decay whose attenuation rises at
//!   1000 centibels per decay time, sustain at the centibel level of generator
//!   37, and a release whose attenuation rises at 1000 centibels per release
//!   time from the level at note off until 960 centibels, where the voice
//!   stops. Every phase length is `2^(timecents/1200)` seconds, and the hold
//!   and decay timecents add `(60 - key) * keynumToVolEnvHold` and
//!   `(60 - key) * keynumToVolEnvDecay`;
//! - the gain is `10^(-attenuation/200)` in amplitude, with the attenuation in
//!   centibels after the modulators;
//! - panning is equal power with `theta = (pan/500 + 1) * pi / 4`;
//! - the low-pass filter is a two-pole RBJ section at
//!   `8.176 * 2^(cents/1200)` Hz, with `Q = 10^(centibels/20)`, a DC gain of
//!   `10^(-centibels/200)` and Q clamped to 25; a cutoff at or above 0.45 of
//!   the output rate bypasses the filter;
//! - modulators: the ten default modulators of sections 8.4.1 to 8.4.10, then
//!   the region list. A region modulator with the same source, destination,
//!   amount source and transform replaces the default; any other modulator
//!   adds. A source value is the controller value scaled to its native range
//!   (MIDI controllers and channel pressure by 128, velocity and key by 127,
//!   the pitch wheel by 16384, the pitch-wheel sensitivity by 128), shaped by
//!   its curve (linear `x`, concave `1 - (1 - x)^2`, convex `x^2`, switch on
//!   `x >= 0.5`), flipped by the direction bit, and made bipolar as `2x - 1`.
//!   The amount multiplies that value and the optional secondary source;
//!   transform 2 takes the absolute value. Destinations 6 (vibrato depth), 8
//!   (filter cutoff), 9 (filter Q), 17 (pan), 48 (attenuation) and 51 (initial
//!   pitch) are applied; the effect-send destinations have no bus and do
//!   nothing. No default modulator targets the vibrato frequency: generator
//!   24 `freqVibLFO` sets it, per section 8.1.3.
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
const DEST_INITIAL_PITCH: u16 = 51;

/// The ten default modulators of the SoundFont 2.01 specification, sections
/// 8.4.1 to 8.4.10, in table order.
const DEFAULT_MODULATORS: [Modulator; 10] = [
    // 8.4.1: velocity to initial attenuation, negative unipolar concave.
    Modulator {
        source: 0x0502,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.2: velocity to initial filter cutoff, with the negative unipolar
    // switch on velocity as the secondary source. The section prints 0x502 but
    // annotates type 3; type 3 is 0x0D02, the switch the text describes.
    Modulator {
        source: 0x0102,
        destination: DEST_FILTER_CUTOFF,
        amount: -2400,
        amount_source: 0x0d02,
        transform: 0,
    },
    // 8.4.3: channel pressure to vibrato LFO pitch depth.
    Modulator {
        source: 0x000d,
        destination: DEST_VIBRATO_DEPTH,
        amount: 50,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.4: MIDI CC1 to vibrato LFO pitch depth.
    Modulator {
        source: 0x0081,
        destination: DEST_VIBRATO_DEPTH,
        amount: 50,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.5: MIDI CC7 to initial attenuation.
    Modulator {
        source: 0x0587,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.6: MIDI CC10 to pan; the section title names pan, its enumeration
    // text says initial attenuation, and the destination summing node is pan.
    Modulator {
        source: 0x028a,
        destination: DEST_PAN,
        amount: 1000,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.7: MIDI CC11 to initial attenuation.
    Modulator {
        source: 0x058b,
        destination: DEST_ATTENUATION,
        amount: 960,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.8: MIDI CC91 to the reverb send; there is no reverb bus.
    Modulator {
        source: 0x00db,
        destination: 16,
        amount: 200,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.9: MIDI CC93 to the chorus send; there is no chorus bus.
    Modulator {
        source: 0x00dd,
        destination: 15,
        amount: 200,
        amount_source: 0,
        transform: 0,
    },
    // 8.4.10: pitch wheel to initial pitch, scaled by the pitch-wheel
    // sensitivity (RPN 0), whose default is two semitones.
    Modulator {
        source: 0x020e,
        destination: DEST_INITIAL_PITCH,
        amount: 12700,
        amount_source: 0x0010,
        transform: 0,
    },
];

struct Voice {
    region: Region,
    channel: u8,
    key: u8,
    velocity: u8,
    position: f64,
    base_cents: f32,
    vib_phase: f64,
    age: u64,
    released: bool,
    release_start_age: u64,
    release_start_cb: f64,
    delay_frames: f64,
    attack_frames: f64,
    hold_frames: f64,
    decay_frames: f64,
    release_frames: f64,
    sustain_cb: f64,
    modulators: Vec<Modulator>,
    filter_z1: f32,
    filter_z2: f32,
}

/// The controls of one MIDI channel.
#[derive(Clone)]
struct Channel {
    controls: [u8; 128],
    pressure: u8,
    sensitivity: u8,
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
            sensitivity: 2,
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

/// The timecents of a key-scaled volume envelope stage, in seconds.
fn scaled_seconds(timecents: f32, keynum: f32, key: u8) -> f64 {
    let scaled = f64::from(timecents) + (60.0 - f64::from(key)) * f64::from(keynum);
    2f64.powf(scaled / 1200.0)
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
    if (source >> 10) & 0x3f > 3 {
        return 0.0;
    }
    let channel = usize::from(voice.channel);
    let index = usize::from((source & 0x7f) as u8);
    let raw = if source & 0x80 != 0 {
        if matches!(index, 0 | 6 | 32 | 38 | 98..=101 | 120..=127) {
            return 0.0;
        }
        f32::from(channels[channel].controls[index]) / 128.0
    } else {
        match index {
            0 => 1.0,
            2 => f32::from(voice.velocity) / 127.0,
            3 => f32::from(voice.key) / 127.0,
            10 => 0.0,
            13 => f32::from(channels[channel].pressure) / 128.0,
            14 => f32::from(bend[channel]) / 16_384.0,
            16 => f32::from(channels[channel].sensitivity) / 128.0,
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
    match modulator.transform {
        0 => {}
        2 => value = value.abs(),
        _ => return 0.0,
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

    /// Set the pitch-wheel sensitivity of a channel, in semitones (RPN 0).
    pub fn pitch_bend_sensitivity(&mut self, channel: u8, semitones: u8) {
        self.channels[usize::from(channel) & 15].sensitivity = semitones & 0x7f;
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
        let rate = f64::from(self.sample_rate);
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
                crate::sf2::attach_modulator(&mut modulators, *modulator);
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
                age: 0,
                released: false,
                release_start_age: 0,
                release_start_cb: 0.0,
                delay_frames: seconds_of(region.delay) * rate,
                attack_frames: seconds_of(region.attack) * rate,
                hold_frames: scaled_seconds(region.hold, region.keynum_to_hold, key) * rate,
                decay_frames: scaled_seconds(region.decay, region.keynum_to_decay, key) * rate,
                release_frames: seconds_of(region.release) * rate,
                sustain_cb: f64::from(region.sustain).clamp(0.0, 1000.0),
                modulators,
                filter_z1: 0.0,
                filter_z2: 0.0,
            });
        }
        self.voices.extend(started);
    }

    /// Release every voice of this channel and key.
    pub fn note_off(&mut self, channel: u8, key: u8) {
        let channel = channel & 15;
        for voice in &mut self.voices {
            if voice.channel == channel && voice.key == key && !voice.released {
                let level = voice.level();
                voice.release_start_cb = if level <= 0.0 {
                    960.0
                } else {
                    (-200.0 * level.log10()).clamp(0.0, 960.0)
                };
                voice.release_start_age = voice.age;
                voice.released = true;
            }
        }
    }

    /// Release every voice.
    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            if !voice.released {
                let level = voice.level();
                voice.release_start_cb = if level <= 0.0 {
                    960.0
                } else {
                    (-200.0 * level.log10()).clamp(0.0, 960.0)
                };
                voice.release_start_age = voice.age;
                voice.released = true;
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
                let level = voice.level() as f32;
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
                let pitch = modulation(DEST_INITIAL_PITCH, &voice, &self.channels, &self.bend);
                let vibrato = depth * vibrato_sine(voice.vib_phase) as f32;
                let cents = voice.base_cents + pitch + vibrato;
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
    fn level(&self) -> f64 {
        if self.released {
            let since = (self.age - self.release_start_age) as f64;
            if self.release_frames <= 0.0 {
                return 0.0;
            }
            let centibels = self.release_start_cb + 1000.0 * since / self.release_frames;
            if centibels >= 960.0 {
                return 0.0;
            }
            return 10f64.powf(-centibels / 200.0);
        }
        let mut since = self.age as f64;
        if since < self.delay_frames {
            return 0.0;
        }
        since -= self.delay_frames;
        if self.attack_frames > 0.0 {
            if since < self.attack_frames {
                return since / self.attack_frames;
            }
            since -= self.attack_frames;
        }
        if since < self.hold_frames {
            return 1.0;
        }
        since -= self.hold_frames;
        let sustain = self.sustain_cb;
        if sustain <= 0.0 {
            return 1.0;
        }
        let centibels = if self.decay_frames <= 0.0 {
            sustain
        } else {
            (1000.0 * since / self.decay_frames).min(sustain)
        };
        if centibels >= 960.0 {
            0.0
        } else {
            10f64.powf(-centibels / 200.0)
        }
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
    fn curves() {
        assert!((curve(0, 0.25) - 0.25).abs() < 1e-6);
        assert!((curve(1, 0.5) - 0.75).abs() < 1e-6);
        assert!((curve(2, 0.5) - 0.25).abs() < 1e-6);
        assert!((curve(3, 0.5) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn default_modulator_table_matches_section_8_4() {
        let expected: [(u16, u16, i16, u16, u16); 10] = [
            (0x0502, 48, 960, 0, 0),
            (0x0102, 8, -2400, 0x0d02, 0),
            (0x000d, 6, 50, 0, 0),
            (0x0081, 6, 50, 0, 0),
            (0x0587, 48, 960, 0, 0),
            (0x028a, 17, 1000, 0, 0),
            (0x058b, 48, 960, 0, 0),
            (0x00db, 16, 200, 0, 0),
            (0x00dd, 15, 200, 0, 0),
            (0x020e, 51, 12700, 0x0010, 0),
        ];
        assert_eq!(DEFAULT_MODULATORS.len(), expected.len());
        for (modulator, wanted) in DEFAULT_MODULATORS.iter().zip(expected) {
            assert_eq!(
                (
                    modulator.source,
                    modulator.destination,
                    modulator.amount,
                    modulator.amount_source,
                    modulator.transform
                ),
                wanted
            );
        }
    }

    #[test]
    fn the_default_table_has_no_vibrato_frequency_entry() {
        // Sections 8.4.3 and 8.4.4 route channel pressure and CC1 to the
        // vibrato depth (destination 6) only. Generator 24 sets the rate.
        assert!(
            !DEFAULT_MODULATORS
                .iter()
                .any(|modulator| modulator.destination == 24)
        );
        assert_eq!(
            DEFAULT_MODULATORS
                .iter()
                .filter(|modulator| modulator.destination == DEST_VIBRATO_DEPTH)
                .count(),
            2
        );
    }

    #[test]
    fn each_default_modulator_reaches_its_destination() {
        let mut channels: [Channel; 16] = std::array::from_fn(|_| Channel::new());
        channels[0].controls[1] = 127;
        channels[0].controls[91] = 127;
        channels[0].controls[93] = 127;
        let mut bend = [8192u16; 16];

        let voice = test_voice(64);
        let attenuation = modulation(DEST_ATTENUATION, &voice, &channels, &bend);
        assert!((attenuation - 236.3).abs() < 0.5, "{attenuation}");

        let voice = test_voice(64);
        assert!(modulation(DEST_FILTER_CUTOFF, &voice, &channels, &bend).abs() < 0.01);
        let voice = test_voice(63);
        let cutoff = modulation(DEST_FILTER_CUTOFF, &voice, &channels, &bend);
        assert!((cutoff + 1209.4).abs() < 1.0, "{cutoff}");
        let voice = test_voice(127);
        assert!(modulation(DEST_FILTER_CUTOFF, &voice, &channels, &bend).abs() < 0.01);

        let voice = test_voice(127);
        let depth = modulation(DEST_VIBRATO_DEPTH, &voice, &channels, &bend);
        assert!((depth - 49.6).abs() < 0.1, "{depth}");

        let voice = test_voice(127);
        let pan = modulation(DEST_PAN, &voice, &channels, &bend);
        assert!(pan.abs() < 0.01, "{pan}");
        assert!((modulation(16, &voice, &channels, &bend) - 198.4).abs() < 0.1);
        assert!((modulation(15, &voice, &channels, &bend) - 198.4).abs() < 0.1);

        bend[0] = 16_383;
        let pitch = modulation(DEST_INITIAL_PITCH, &voice, &channels, &bend);
        assert!((pitch - 198.4).abs() < 0.2, "{pitch}");
        bend[0] = 0;
        let pitch = modulation(DEST_INITIAL_PITCH, &voice, &channels, &bend);
        assert!((pitch + 198.4).abs() < 0.2, "{pitch}");
        bend[0] = 8192;
        assert!(modulation(DEST_INITIAL_PITCH, &voice, &channels, &bend).abs() < 0.01);
    }

    #[test]
    fn controller_sources_use_the_section_9_5_scales() {
        let mut channels: [Channel; 16] = std::array::from_fn(|_| Channel::new());
        let bend = [8192u16; 16];
        let voice = test_voice(127);
        channels[0].controls[1] = 127;
        let depth = modulation(DEST_VIBRATO_DEPTH, &voice, &channels, &bend);
        assert!((depth - 49.6).abs() < 0.01, "{depth}");
        channels[0].pressure = 127;
        let depth = modulation(DEST_VIBRATO_DEPTH, &voice, &channels, &bend);
        assert!((depth - 99.2).abs() < 0.02, "{depth}");

        channels[0].controls[10] = 0;
        assert!((modulation(DEST_PAN, &voice, &channels, &bend) + 1000.0).abs() < 0.01);
        channels[0].controls[10] = 127;
        let pan = modulation(DEST_PAN, &voice, &channels, &bend);
        assert!((pan - 984.4).abs() < 0.1, "{pan}");

        channels[0].controls[7] = 0;
        channels[0].controls[11] = 0;
        let attenuation = modulation(DEST_ATTENUATION, &voice, &channels, &bend);
        assert!((attenuation - 1920.0).abs() < 0.1, "{attenuation}");
    }

    #[test]
    fn keynum_to_hold_and_decay_scale_the_times() {
        assert!((scaled_seconds(-1200.0, 50.0, 60) - 0.5).abs() < 1e-9);
        let high = scaled_seconds(-1200.0, 50.0, 72);
        assert!((high - 0.5 * 2f64.powf(-600.0 / 1200.0)).abs() < 1e-9);
        let low = scaled_seconds(-1200.0, 50.0, 48);
        assert!((low - 0.5 * 2f64.powf(600.0 / 1200.0)).abs() < 1e-9);
        assert!(high < 0.5 && low > 0.5);
    }

    #[test]
    fn envelope_stages_are_timed() {
        let mut voice = test_voice(127);
        voice.delay_frames = 100.0;
        voice.attack_frames = 400.0;
        voice.hold_frames = 200.0;
        voice.decay_frames = 400.0;
        voice.release_frames = 400.0;
        voice.sustain_cb = 120.0;

        voice.age = 50;
        assert!(voice.level() == 0.0);
        voice.age = 300;
        assert!((voice.level() - 0.5).abs() < 1e-9);
        voice.age = 600;
        assert!((voice.level() - 1.0).abs() < 1e-9);
        voice.age = 1000;
        let sustain = voice.level();
        assert!((sustain - 10f64.powf(-0.6)).abs() < 1e-9, "{sustain}");

        voice.release_start_cb = -200.0 * sustain.log10();
        voice.release_start_age = 1000;
        voice.released = true;
        voice.age = 1100;
        let releasing = voice.level();
        assert!((releasing - 10f64.powf(-370.0 / 200.0)).abs() < 1e-9);
        voice.age = 1336;
        assert!(voice.level() == 0.0);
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
            delay: -12000.0,
            attack: -12000.0,
            hold: -12000.0,
            decay: -12000.0,
            sustain: 0.0,
            release: -12000.0,
            keynum_to_hold: 0.0,
            keynum_to_decay: 0.0,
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
            age: 0,
            released: false,
            release_start_age: 0,
            release_start_cb: 0.0,
            delay_frames: 0.0,
            attack_frames: 0.0,
            hold_frames: 0.0,
            decay_frames: 0.0,
            release_frames: 0.0,
            sustain_cb: 0.0,
            modulators: DEFAULT_MODULATORS.to_vec(),
            filter_z1: 0.0,
            filter_z2: 0.0,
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
        // Half amplitude sample at full envelope. The default CC7 and CC11
        // sources reach 127/128, which leaves 0.117 cB of attenuation.
        let gain = 10f32.powf(-0.117 / 200.0);
        let expected = (0.5 * gain * std::f32::consts::FRAC_1_SQRT_2 * 32_767.0).round() as i16;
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

    #[test]
    fn freq_vib_lfo_sets_the_phase_rate() {
        let mut bank = constant_bank(16_384, 1);
        bank.presets[0].regions[0].vib_rate = 1200.0;
        let mut synth = Synth::new(bank, 48_000).expect("synth");
        synth.note_on(0, 60, 127);
        let _ = synth.render(480);
        let phase = synth.voices[0].vib_phase;
        let expected = 480.0 * std::f64::consts::TAU * cents_to_hz(1200.0) / 48_000.0;
        assert!((phase - expected).abs() < 1e-9, "{phase} != {expected}");
    }

    #[test]
    fn high_resonance_filter_is_stable_at_96_khz() {
        let mut bank = constant_bank(16_384, 1);
        bank.presets[0].regions[0].filter_fc = 13_500.0;
        bank.presets[0].regions[0].filter_q = 240.0;
        let mut synth = Synth::new(bank, 96_000).expect("synth");
        synth.note_on(0, 60, 127);
        let pcm = synth.render(9_600);
        let peak = pcm
            .iter()
            .map(|sample| i32::from(*sample).abs())
            .max()
            .unwrap_or(0);
        assert!(peak < 2_000, "the filter ran away: {peak}");
    }

    #[test]
    fn pitch_bend_sensitivity_scales_the_wheel() {
        let bank = constant_bank(16_384, 1);
        let mut synth = Synth::new(bank, 48_000).expect("synth");
        synth.pitch_bend(0, 16_383);
        synth.pitch_bend_sensitivity(0, 12);
        synth.note_on(0, 60, 127);
        let voice = &synth.voices[0];
        let cents = modulation(DEST_INITIAL_PITCH, voice, &synth.channels, &synth.bend);
        assert!((cents - 1190.5).abs() < 0.5, "{cents}");
    }
}
