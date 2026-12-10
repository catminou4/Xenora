// SPDX-License-Identifier: GPL-3.0-or-later

//! The FXEcho echo effect: public parameters and an original bounded delay
//! line with feedback.
//!
//! The parameter names, ranges and units follow the public FXECHO_PARAMETERS
//! documentation. The signal processing is a Xenora design: one circular
//! delay line per channel, the wet and dry paths mixed by the documented
//! ratio. It does not reproduce the output of any other echo.

use crate::hresult::Error;

const MIN_DELAY: f32 = 1.0;
const MAX_DELAY: f32 = 2_000.0;

/// The settings of the echo, as in FXECHO_PARAMETERS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EchoParameters {
    /// Ratio of wet to dry signal, zero to one.
    pub wet_dry_mix: f32,
    /// Amount of output fed back into the delay line, zero to one.
    pub feedback: f32,
    /// Delay in milliseconds.
    pub delay: f32,
}

impl Default for EchoParameters {
    /// The published default values.
    fn default() -> Self {
        Self {
            wet_dry_mix: 0.5,
            feedback: 0.5,
            delay: 500.0,
        }
    }
}

impl EchoParameters {
    /// The size of the packed public structure in bytes.
    pub const SIZE: usize = 12;

    /// Decodes the packed public structure. Ranges are checked separately.
    pub fn parse(bytes: &[u8; Self::SIZE]) -> Self {
        let float = |at: usize| {
            f32::from_bits(u32::from_le_bytes(
                bytes[at..at + 4].try_into().expect("in range"),
            ))
        };
        Self {
            wet_dry_mix: float(0),
            feedback: float(4),
            delay: float(8),
        }
    }

    /// Encodes the packed public structure.
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[..4].copy_from_slice(&self.wet_dry_mix.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.feedback.to_le_bytes());
        bytes[8..].copy_from_slice(&self.delay.to_le_bytes());
        bytes
    }

    /// Validates the documented parameter ranges.
    pub fn validate(&self) -> Result<(), Error> {
        if !self.wet_dry_mix.is_finite()
            || !(0.0..=1.0).contains(&self.wet_dry_mix)
            || !self.feedback.is_finite()
            || !(0.0..=1.0).contains(&self.feedback)
            || !self.delay.is_finite()
            || !(MIN_DELAY..=MAX_DELAY).contains(&self.delay)
        {
            return Err(Error::InvalidArg("the echo parameters are out of range"));
        }
        Ok(())
    }
}

/// The processing memory of one echo instance: one circular delay line per
/// channel, sized for the longest documented delay.
#[derive(Clone)]
pub(crate) struct Echo {
    rate: u32,
    channels: usize,
    /// Interleaved per-channel lines, each `capacity` frames long.
    lines: Vec<f64>,
    capacity: usize,
    cursor: usize,
}

impl Echo {
    pub fn new(rate: u32, channels: usize) -> Echo {
        let capacity = (f64::from(rate) * f64::from(MAX_DELAY) / 1000.0).ceil() as usize + 2;
        Echo {
            rate,
            channels,
            lines: vec![0.0; capacity * channels],
            capacity,
            cursor: 0,
        }
    }

    pub fn matches(&self, rate: u32, channels: usize) -> bool {
        self.rate == rate && self.channels == channels
    }

    /// Runs the echo over interleaved frames in place.
    pub fn process(&mut self, parameters: &EchoParameters, signal: &mut [f64]) {
        let delay_frames = ((f64::from(self.rate) * f64::from(parameters.delay) / 1000.0) as usize)
            .min(self.capacity - 1)
            .max(1);
        let feedback = f64::from(parameters.feedback);
        let wet = f64::from(parameters.wet_dry_mix);
        let dry = 1.0 - wet;
        for frame in signal.chunks_exact_mut(self.channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                let line = &mut self.lines[channel * self.capacity..(channel + 1) * self.capacity];
                let read = (self.cursor + self.capacity - delay_frames) % self.capacity;
                let delayed = line[read];
                line[self.cursor] = *sample + delayed * feedback;
                *sample = *sample * dry + delayed * wet;
            }
            self.cursor = (self.cursor + 1) % self.capacity;
        }
    }

    /// Whether the delay lines still hold energy.
    pub fn is_ringing(&self) -> bool {
        self.lines.iter().any(|sample| *sample != 0.0)
    }
}
