// SPDX-License-Identifier: GPL-3.0-or-later

//! Polyphase windowed-sinc resampling with continuous streaming state.
//!
//! The kernel is a Kaiser-windowed sinc designed at
//!
//! ```text
//! cutoff = 0.95 * min(1, dst / src)      (cycles per source sample)
//! half   = ceil(16 / cutoff)             (source samples, capped at 128)
//! h(x)   = cutoff * sinc(cutoff * x) * kaiser(x / half, beta = 8)
//! ```
//!
//! and it is sampled into [`PHASES`] fractional phases. Each phase is
//! normalised to unity gain, so a constant input is reproduced exactly. An
//! output sample at source position `p` sums the taps that cover
//! `floor(p) - half + 1 ..= floor(p) + half`, and the fractional part selects
//! the phase with linear interpolation between the two nearest phases.
//!
//! The filter needs source samples that follow the current output, so a
//! streaming caller must push input before it pulls output; the additional
//! latency is `half` source samples. Pushing the same signal in one chunk or
//! in many chunks produces identical output because the arithmetic depends
//! only on absolute source positions.
//!
//! The window and the interpolation rule are this crate's own design, not a
//! measurement of any hardware resampler. Nothing here was compared with a
//! Windows audio stack.

use std::collections::VecDeque;

use crate::CodecError;

/// Fractional phases stored in the coefficient table.
pub const PHASES: usize = 256;

/// Taps per side of the prototype filter at the input rate.
pub const TAPS_PER_SIDE: f64 = 16.0;

/// Largest half-width in source samples.
pub const MAX_HALF_WIDTH: usize = 128;

/// Kaiser window parameter.
const KAISER_BETA: f64 = 8.0;

/// Fraction of the smaller Nyquist frequency the filter passes.
const CUTOFF_GUARD: f64 = 0.95;

/// Smallest and largest sample rates this crate accepts.
const MIN_RATE: u32 = 1_000;
const MAX_RATE: u32 = 768_000;

/// A single-channel streaming resampler.
#[derive(Debug, Clone)]
pub struct Resampler {
    source_rate: u32,
    target_rate: u32,
    taps: usize,
    half_width: i64,
    coefficients: Vec<f32>,
    input: VecDeque<f32>,
    input_start: i64,
    total_input: u64,
    next_output: u64,
    finished: bool,
}

impl Resampler {
    /// Build a resampler from a source rate to a target rate in hertz.
    ///
    /// Equal rates are accepted; the filter still applies its anti-imaging
    /// low pass, so a caller that needs a plain copy should not construct a
    /// resampler at all.
    pub fn new(source_rate: u32, target_rate: u32) -> Result<Self, CodecError> {
        for rate in [source_rate, target_rate] {
            if !(MIN_RATE..=MAX_RATE).contains(&rate) {
                return Err(CodecError::Unsupported(
                    "a sample rate outside 1000..=768000 Hz is not modelled",
                ));
            }
        }
        let ratio = f64::from(target_rate) / f64::from(source_rate);
        let cutoff = CUTOFF_GUARD * ratio.min(1.0);
        let half_width = (TAPS_PER_SIDE / cutoff).ceil() as i64;
        let half_width = usize::try_from(half_width)
            .unwrap_or(MAX_HALF_WIDTH)
            .clamp(1, MAX_HALF_WIDTH);
        let taps = 2 * half_width;
        let coefficients = build_coefficients(cutoff, half_width as f64, taps);
        Ok(Self {
            source_rate,
            target_rate,
            taps,
            half_width: half_width as i64,
            coefficients,
            input: VecDeque::new(),
            input_start: 0,
            total_input: 0,
            next_output: 0,
            finished: false,
        })
    }

    /// The source rate in hertz.
    pub const fn source_rate(&self) -> u32 {
        self.source_rate
    }

    /// The target rate in hertz.
    pub const fn target_rate(&self) -> u32 {
        self.target_rate
    }

    /// Taps evaluated for each output sample on each side of its position.
    pub const fn half_width(&self) -> usize {
        self.half_width as usize
    }

    /// Source samples the filter looks ahead, which is the added latency of a
    /// streaming caller.
    pub const fn lookahead(&self) -> usize {
        self.half_width as usize
    }

    /// Frames pushed so far.
    pub const fn input_frames(&self) -> u64 {
        self.total_input
    }

    /// Total output frames this stream will produce at its current input length.
    pub fn expected_output_frames(&self) -> u64 {
        self.total_input * u64::from(self.target_rate) / u64::from(self.source_rate)
    }

    /// Frames produced so far.
    pub const fn output_frames(&self) -> u64 {
        self.next_output
    }

    /// Whether every expected output frame has been produced.
    pub fn is_drained(&self) -> bool {
        self.finished && self.next_output >= self.expected_output_frames()
    }

    /// Append source samples. Non-finite samples are refused, because they
    /// would spread through the filter to every later output.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), CodecError> {
        if self.finished {
            return Err(CodecError::Format(
                "a finished resampler cannot accept more input",
            ));
        }
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err(CodecError::Format("a source sample is not finite"));
        }
        self.input.extend(samples.iter().copied());
        self.total_input += samples.len() as u64;
        Ok(())
    }

    /// Produce output frames that the pushed input already covers and return
    /// the number written. The remaining slots are left unchanged.
    pub fn pull(&mut self, output: &mut [f32]) -> usize {
        self.produce(output, false)
    }

    /// Mark the end of the stream and produce the remaining output frames.
    ///
    /// Source samples after the pushed input are treated as silence, so the
    /// last `half_width` frames of filtered signal still appear. The total
    /// count is [`expected_output_frames`](Self::expected_output_frames).
    pub fn finish(&mut self, output: &mut [f32]) -> usize {
        self.finished = true;
        self.produce(output, true)
    }

    /// Discard all state and buffered input, keeping the filter design.
    pub fn reset(&mut self) {
        self.input.clear();
        self.input_start = 0;
        self.total_input = 0;
        self.next_output = 0;
        self.finished = false;
    }

    fn produce(&mut self, output: &mut [f32], allow_end: bool) -> usize {
        let mut written = 0;
        while written < output.len() {
            if self.next_output >= self.expected_output_frames() && self.finished {
                break;
            }
            let position = self.source_position(self.next_output);
            let last = position.floor() as i64 + self.half_width;
            let available = self.input_start + self.input.len() as i64 - 1;
            if last > available && !allow_end {
                break;
            }
            output[written] = self.evaluate(position);
            written += 1;
            self.next_output += 1;
            self.trim();
        }
        written
    }

    fn source_position(&self, output_index: u64) -> f64 {
        output_index as f64 * f64::from(self.source_rate) / f64::from(self.target_rate)
    }

    fn evaluate(&self, position: f64) -> f32 {
        let base = position.floor();
        let fraction = position - base;
        let phase = fraction * PHASES as f64;
        let low = phase.floor() as usize;
        let blend = (phase - low as f64) as f32;
        let low = low.min(PHASES - 1);
        let high = low + 1;
        let first = base as i64 - self.half_width + 1;
        let mut sum = 0.0f32;
        for tap in 0..self.taps {
            let weight = self.coefficients[low * self.taps + tap] * (1.0 - blend)
                + self.coefficients[high * self.taps + tap] * blend;
            sum += weight * self.sample(first + tap as i64);
        }
        sum
    }

    fn sample(&self, index: i64) -> f32 {
        if index < self.input_start {
            return 0.0;
        }
        let offset = (index - self.input_start) as usize;
        self.input.get(offset).copied().unwrap_or(0.0)
    }

    fn trim(&mut self) {
        let position = self.source_position(self.next_output);
        let keep_from = position.floor() as i64 - self.half_width + 1;
        while self.input_start < keep_from && !self.input.is_empty() {
            self.input.pop_front();
            self.input_start += 1;
        }
    }
}

fn build_coefficients(cutoff: f64, half_width: f64, taps: usize) -> Vec<f32> {
    let mut coefficients = vec![0.0; (PHASES + 1) * taps];
    let norm = bessel_i0(KAISER_BETA);
    for phase in 0..=PHASES {
        let fraction = phase as f64 / PHASES as f64;
        let mut sum = 0.0;
        for (tap, weight) in coefficients[phase * taps..(phase + 1) * taps]
            .iter_mut()
            .enumerate()
        {
            let distance = tap as f64 - half_width + 1.0 - fraction;
            let window = if distance.abs() >= half_width {
                0.0
            } else {
                let ratio = distance / half_width;
                bessel_i0(KAISER_BETA * (1.0 - ratio * ratio).max(0.0).sqrt()) / norm
            };
            let value = cutoff * sinc(cutoff * distance) * window;
            *weight = value as f32;
            sum += value;
        }
        if sum != 0.0 {
            let scale = (1.0 / sum) as f32;
            for weight in &mut coefficients[phase * taps..(phase + 1) * taps] {
                *weight *= scale;
            }
        }
    }
    coefficients
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
    }
}

fn bessel_i0(x: f64) -> f64 {
    let half = x / 2.0;
    let mut sum = 1.0;
    let mut term = 1.0;
    for order in 1..=32 {
        let factor = half / f64::from(order);
        term *= factor * factor;
        sum += term;
        if term < 1e-17 * sum {
            break;
        }
    }
    sum
}

/// Interleaved multi-channel resampling built from one [`Resampler`] per
/// channel.
#[derive(Debug, Clone)]
pub struct InterleavedResampler {
    channels: usize,
    channel_resamplers: Vec<Resampler>,
}

impl InterleavedResampler {
    /// Build one resampler per channel.
    pub fn new(source_rate: u32, target_rate: u32, channels: usize) -> Result<Self, CodecError> {
        if channels == 0 || channels > 8 {
            return Err(CodecError::Unsupported(
                "interleaved resampling supports one to eight channels",
            ));
        }
        let channel_resamplers = (0..channels)
            .map(|_| Resampler::new(source_rate, target_rate))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            channels,
            channel_resamplers,
        })
    }

    /// Number of interleaved channels.
    pub const fn channels(&self) -> usize {
        self.channels
    }

    /// Append complete interleaved frames.
    pub fn push_interleaved(&mut self, samples: &[f32]) -> Result<(), CodecError> {
        if !samples.len().is_multiple_of(self.channels) {
            return Err(CodecError::Format(
                "the sample count is not a whole number of frames",
            ));
        }
        let mut scratch = Vec::with_capacity(samples.len() / self.channels);
        for channel in 0..self.channels {
            scratch.clear();
            scratch.extend(samples.iter().skip(channel).step_by(self.channels));
            self.channel_resamplers[channel].push(&scratch)?;
        }
        Ok(())
    }

    /// Produce whole interleaved frames and return the frame count written.
    pub fn pull_interleaved(&mut self, output: &mut [f32]) -> usize {
        self.produce_interleaved(output, false)
    }

    /// Finish the stream and produce the remaining interleaved frames.
    pub fn finish_interleaved(&mut self, output: &mut [f32]) -> usize {
        self.produce_interleaved(output, true)
    }

    fn produce_interleaved(&mut self, output: &mut [f32], finish: bool) -> usize {
        let room = output.len() / self.channels;
        let mut scratch: Vec<f32> = vec![0.0; room];
        let mut frames = room;
        for channel in 0..self.channels {
            let written = if finish {
                self.channel_resamplers[channel].finish(&mut scratch[..frames])
            } else {
                self.channel_resamplers[channel].pull(&mut scratch[..frames])
            };
            for frame in 0..written {
                output[frame * self.channels + channel] = scratch[frame];
            }
            if channel == 0 {
                frames = written;
            }
        }
        frames
    }
}
