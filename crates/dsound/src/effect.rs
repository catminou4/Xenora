// SPDX-License-Identifier: GPL-3.0-or-later

//! Original bounded DSP approximations for the desktop DirectSound effect controls.
//! These algorithms are not the proprietary Windows DMO implementations.

use crate::{Error, MIX_RATE};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Effect {
    Echo {
        wet_dry_mix: f32,
        feedback: f32,
        left_delay: f32,
        right_delay: f32,
        pan_delay: bool,
    },
    Chorus {
        wet_dry_mix: f32,
        depth: f32,
        feedback: f32,
        frequency: f32,
        waveform: u32,
        delay: f32,
        phase: i32,
    },
    Flanger {
        wet_dry_mix: f32,
        depth: f32,
        feedback: f32,
        frequency: f32,
        waveform: u32,
        delay: f32,
        phase: i32,
    },
    Distortion {
        gain: f32,
        edge: f32,
        post_eq_center_frequency: f32,
        post_eq_bandwidth: f32,
        pre_lowpass_cutoff: f32,
    },
    Compressor {
        gain: f32,
        attack: f32,
        release: f32,
        threshold: f32,
        ratio: f32,
        predelay: f32,
    },
    ParamEq {
        center: f32,
        bandwidth: f32,
        gain: f32,
    },
    Gargle {
        rate_hz: u32,
        wave_shape: u32,
    },
    WavesReverb {
        in_gain: f32,
        reverb_mix: f32,
        reverb_time: f32,
        high_freq_rt_ratio: f32,
    },
}
fn within(x: f32, min: f32, max: f32) -> bool {
    (min..=max).contains(&x)
}
fn db(x: f32) -> f32 {
    10_f32.powf(x / 20.0)
}
fn frames(ms: f32) -> usize {
    (ms * MIX_RATE as f32 / 1000.0).round() as usize
}
impl Effect {
    pub fn validate(self) -> Result<(), Error> {
        let valid = match self {
            Self::Echo {
                wet_dry_mix,
                feedback,
                left_delay,
                right_delay,
                ..
            } => {
                within(wet_dry_mix, 0.0, 100.0)
                    && within(feedback, 0.0, 100.0)
                    && within(left_delay, 1.0, 2000.0)
                    && within(right_delay, 1.0, 2000.0)
            }
            Self::Chorus {
                wet_dry_mix,
                depth,
                feedback,
                frequency,
                waveform,
                delay,
                phase,
            }
            | Self::Flanger {
                wet_dry_mix,
                depth,
                feedback,
                frequency,
                waveform,
                delay,
                phase,
            } => {
                within(wet_dry_mix, 0.0, 100.0)
                    && within(depth, 0.0, 100.0)
                    && within(feedback, -99.0, 99.0)
                    && within(frequency, 0.0, 10.0)
                    && waveform <= 1
                    && (0..=4).contains(&phase)
                    && within(
                        delay,
                        0.0,
                        if matches!(self, Self::Chorus { .. }) {
                            20.0
                        } else {
                            4.0
                        },
                    )
            }
            Self::Distortion {
                gain,
                edge,
                post_eq_center_frequency,
                post_eq_bandwidth,
                pre_lowpass_cutoff,
            } => {
                within(gain, -60.0, 0.0)
                    && within(edge, 0.0, 100.0)
                    && [
                        post_eq_center_frequency,
                        post_eq_bandwidth,
                        pre_lowpass_cutoff,
                    ]
                    .into_iter()
                    .all(|x| within(x, 100.0, 8000.0))
            }
            Self::Compressor {
                gain,
                attack,
                release,
                threshold,
                ratio,
                predelay,
            } => {
                within(gain, -60.0, 60.0)
                    && within(attack, 0.01, 500.0)
                    && within(release, 50.0, 3000.0)
                    && within(threshold, -60.0, 0.0)
                    && within(ratio, 1.0, 100.0)
                    && within(predelay, 0.0, 4.0)
            }
            Self::ParamEq {
                center,
                bandwidth,
                gain,
            } => {
                within(center, 80.0, 16000.0)
                    && within(bandwidth, 1.0, 36.0)
                    && within(gain, -15.0, 15.0)
            }
            Self::Gargle {
                rate_hz,
                wave_shape,
            } => (1..=1000).contains(&rate_hz) && wave_shape <= 1,
            Self::WavesReverb {
                in_gain,
                reverb_mix,
                reverb_time,
                high_freq_rt_ratio,
            } => {
                within(in_gain, -96.0, 0.0)
                    && within(reverb_mix, -96.0, 0.0)
                    && within(reverb_time, 0.001, 3000.0)
                    && within(high_freq_rt_ratio, 0.001, 0.999)
            }
        };
        if valid {
            Ok(())
        } else {
            Err(Error::InvalidArgument)
        }
    }
}
/// A fixed-delay stereo line. Each filter has its own read/write cursor.
struct DelayLine {
    samples: Vec<[f32; 2]>,
    cursor: usize,
}

impl DelayLine {
    fn new(ms: f32) -> Self {
        Self {
            samples: vec![[0.0; 2]; frames(ms)],
            cursor: 0,
        }
    }

    fn delayed(&self) -> [f32; 2] {
        self.samples[self.cursor]
    }

    fn push(&mut self, frame: [f32; 2]) {
        self.samples[self.cursor] = frame;
        self.cursor = (self.cursor + 1) % self.samples.len();
    }
}

struct Comb {
    delay: DelayLine,
    feedback: f32,
    lowpass: [f32; 2],
}

impl Comb {
    fn new(ms: f32, decay_ms: f32) -> Self {
        Self {
            delay: DelayLine::new(ms),
            feedback: db(-60.0 * ms / decay_ms),
            lowpass: [0.0; 2],
        }
    }

    fn process(&mut self, input: [f32; 2], damping: f32) -> [f32; 2] {
        let output = self.delay.delayed();
        for (low, sample) in self.lowpass.iter_mut().zip(output) {
            *low += damping * (sample - *low);
        }
        self.delay.push(std::array::from_fn(|i| {
            input[i] + self.lowpass[i] * self.feedback
        }));
        output
    }
}

/// Original Schroeder topology: parallel damped feedback combs followed by
/// two serial all-pass sections. The topology and delay lengths are a Xenora
/// approximation of the documented effect controls.
struct Reverb {
    combs: [Comb; 4],
    allpass: [DelayLine; 2],
}

impl Reverb {
    fn new(decay_ms: f32) -> Self {
        Self {
            combs: [29.7, 37.1, 41.1, 43.7].map(|ms| Comb::new(ms, decay_ms)),
            allpass: [5.0, 1.7].map(DelayLine::new),
        }
    }

    fn process(&mut self, input: [f32; 2], damping: f32) -> [f32; 2] {
        let mut wet = [0.0; 2];
        for comb in &mut self.combs {
            for (sum, sample) in wet.iter_mut().zip(comb.process(input, damping)) {
                *sum += sample * 0.25;
            }
        }
        for line in &mut self.allpass {
            // All-pass recurrence H(z) = (z^-D - g) / (1 - g z^-D).
            let delayed = line.delayed();
            let output = std::array::from_fn(|i| delayed[i] - 0.5 * wet[i]);
            line.push(std::array::from_fn(|i| wet[i] + 0.5 * output[i]));
            wet = output;
        }
        wet
    }
}

/// Peaking biquad with normalized coefficients, using a transposed direct
/// form II recurrence in f64. Bandwidth is specified in semitones; convert
/// to octaves and compensate for bilinear-transform frequency warping.
struct PeakingEq {
    b: [f64; 3],
    a: [f64; 2],
    history: [[f64; 2]; 2],
}

impl PeakingEq {
    fn new(center: f32, bandwidth: f32, gain: f32) -> Self {
        let w0 = std::f64::consts::TAU * f64::from(center) / f64::from(MIX_RATE);
        let (sin, cos) = w0.sin_cos();
        let octave_width = f64::from(bandwidth) / 12.0;
        let alpha = sin * (std::f64::consts::LN_2 * 0.5 * octave_width * w0 / sin).sinh();
        let amplitude = 10_f64.powf(f64::from(gain) / 40.0);
        let denominator = 1.0 + alpha / amplitude;
        Self {
            b: [
                (1.0 + alpha * amplitude) / denominator,
                -2.0 * cos / denominator,
                (1.0 - alpha * amplitude) / denominator,
            ],
            a: [
                -2.0 * cos / denominator,
                (1.0 - alpha / amplitude) / denominator,
            ],
            history: [[0.0; 2]; 2],
        }
    }

    fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|channel| {
            let sample = f64::from(input[channel]);
            let history = &mut self.history[channel];
            let output = self.b[0] * sample + history[0];
            history[0] = self.b[1] * sample - self.a[0] * output + history[1];
            history[1] = self.b[2] * sample - self.a[1] * output;
            output as f32
        })
    }
}

pub(crate) struct EffectState {
    pub parameters: Effect,
    delay: Vec<[f32; 2]>,
    cursor: usize,
    phase: f64,
    low: [f32; 2],
    band: [f32; 2],
    envelope: f32,
    reverb: Option<Reverb>,
    eq: Option<PeakingEq>,
}
impl EffectState {
    pub(crate) fn new(parameters: Effect) -> Self {
        let capacity = match parameters {
            Effect::Echo {
                left_delay,
                right_delay,
                ..
            } => frames(left_delay.max(right_delay)) + 1,
            Effect::Chorus { delay, .. } | Effect::Flanger { delay, .. } => frames(delay * 2.0) + 2,
            Effect::Compressor { predelay, .. } => frames(predelay) + 1,
            _ => 1,
        };
        Self {
            parameters,
            delay: vec![[0.0; 2]; capacity],
            cursor: 0,
            phase: 0.0,
            low: [0.0; 2],
            band: [0.0; 2],
            envelope: 0.0,
            reverb: match parameters {
                Effect::WavesReverb { reverb_time, .. } => Some(Reverb::new(reverb_time)),
                _ => None,
            },
            eq: match parameters {
                Effect::ParamEq {
                    center,
                    bandwidth,
                    gain,
                } => Some(PeakingEq::new(center, bandwidth, gain)),
                _ => None,
            },
        }
    }
    fn prior(&self, lag: usize, channel: usize) -> f32 {
        self.delay
            [(self.cursor + self.delay.len() - lag.min(self.delay.len() - 1)) % self.delay.len()]
            [channel]
    }
    fn push(&mut self, frame: [f32; 2]) {
        self.delay[self.cursor] = frame;
        self.cursor = (self.cursor + 1) % self.delay.len();
    }
    fn advance(&mut self, hz: f32) {
        self.phase = (self.phase + f64::from(hz) / f64::from(MIX_RATE)) % 1.0;
    }
    fn wave(phase: f64, kind: u32) -> f32 {
        if kind == 0 {
            (1.0 - (2.0 * phase - 1.0).abs()) as f32
        } else {
            (0.5 + 0.5 * (phase * std::f64::consts::TAU).sin()) as f32
        }
    }
    pub(crate) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let out = match self.parameters {
            Effect::Echo {
                wet_dry_mix,
                feedback,
                left_delay,
                right_delay,
                pan_delay,
            } => {
                let wet = [
                    self.prior(frames(left_delay), 0),
                    self.prior(frames(right_delay), 1),
                ];
                let fb = if pan_delay { [wet[1], wet[0]] } else { wet };
                self.push(std::array::from_fn(|i| input[i] + fb[i] * feedback / 100.0));
                std::array::from_fn(|i| {
                    input[i] * (1.0 - wet_dry_mix / 100.0) + wet[i] * wet_dry_mix / 100.0
                })
            }
            Effect::Chorus {
                wet_dry_mix,
                depth,
                feedback,
                frequency,
                waveform,
                delay,
                phase,
            }
            | Effect::Flanger {
                wet_dry_mix,
                depth,
                feedback,
                frequency,
                waveform,
                delay,
                phase,
            } => {
                let wet = std::array::from_fn::<_, 2, _>(|i| {
                    let p =
                        (self.phase + i as f64 * (f64::from(phase) - 2.0) / 4.0).rem_euclid(1.0);
                    let lag = frames(
                        delay * (1.0 + depth / 100.0 * (2.0 * Self::wave(p, waveform) - 1.0)),
                    );
                    if lag == 0 {
                        input[i]
                    } else {
                        self.prior(lag, i)
                    }
                });
                self.push(std::array::from_fn(|i| {
                    input[i] + wet[i] * feedback / 100.0
                }));
                self.advance(frequency);
                std::array::from_fn(|i| {
                    input[i] * (1.0 - wet_dry_mix / 100.0) + wet[i] * wet_dry_mix / 100.0
                })
            }
            Effect::Gargle {
                rate_hz,
                wave_shape,
            } => {
                let gain = if wave_shape == 0 {
                    Self::wave(self.phase, 0)
                } else {
                    f32::from(self.phase < 0.5)
                };
                self.advance(rate_hz as f32);
                input.map(|x| x * gain)
            }
            Effect::ParamEq { gain, .. } => {
                if gain == 0.0 {
                    input
                } else {
                    self.eq
                        .as_mut()
                        .expect("equalizer state matches effect")
                        .process(input)
                }
            }
            Effect::Distortion {
                gain,
                edge,
                post_eq_center_frequency,
                post_eq_bandwidth,
                pre_lowpass_cutoff,
            } => {
                let alpha =
                    1.0 - (-std::f32::consts::TAU * pre_lowpass_cutoff / MIX_RATE as f32).exp();
                let shaped: [f32; 2] = std::array::from_fn(|i| {
                    self.low[i] += alpha * (input[i] - self.low[i]);
                    (self.low[i] * (1.0 + edge / 10.0)).tanh() * db(gain)
                });
                let beta = 1.0
                    - (-std::f32::consts::TAU * post_eq_center_frequency / MIX_RATE as f32).exp();
                std::array::from_fn(|i| {
                    self.band[i] += beta * (shaped[i] - self.band[i]);
                    shaped[i] + (shaped[i] - self.band[i]) * (post_eq_bandwidth / 8000.0)
                })
            }
            Effect::Compressor {
                gain,
                attack,
                release,
                threshold,
                ratio,
                predelay,
            } => {
                let peak = input[0].abs().max(input[1].abs());
                let time = if peak > self.envelope {
                    attack
                } else {
                    release
                };
                let alpha = 1.0 - (-1000.0 / (time * MIX_RATE as f32)).exp();
                self.envelope += alpha * (peak - self.envelope);
                let level = 20.0 * self.envelope.max(1e-12).log10();
                let gain = db(gain - (level - threshold).max(0.0) * (1.0 - 1.0 / ratio));
                let lag = frames(predelay);
                let delayed = if lag == 0 {
                    input
                } else {
                    [self.prior(lag, 0), self.prior(lag, 1)]
                };
                self.push(input);
                delayed.map(|x| x * gain)
            }
            Effect::WavesReverb {
                in_gain,
                reverb_mix,
                high_freq_rt_ratio,
                ..
            } => {
                let dry = input.map(|x| x * db(in_gain));
                let wet = self
                    .reverb
                    .as_mut()
                    .expect("reverb state matches effect")
                    .process(dry, high_freq_rt_ratio);
                std::array::from_fn(|i| dry[i] + wet[i] * db(reverb_mix))
            }
        };
        // Preserve finite feedback state under repeated high-gain effect chains.
        out.map(|x| x.clamp(-16.0, 16.0))
    }
}
