// SPDX-License-Identifier: GPL-3.0-or-later

//! The FXMasteringLimiter volume limiter: public parameters and an original
//! envelope-following peak limiter.
//!
//! The parameter names, ranges and units follow the public
//! FXMASTERINGLIMITER_PARAMETERS documentation. The signal processing is a
//! Xenora design: a peak envelope with instantaneous attack, a gain computer
//! that holds peaks at the loudness threshold and a release ramp of the
//! documented duration. It does not reproduce the output of any other
//! limiter.

use crate::hresult::Error;

const MIN_RELEASE: u32 = 1;
const MAX_RELEASE: u32 = 20;
const MIN_LOUDNESS: u32 = 1;
const MAX_LOUDNESS: u32 = 1_800;

/// The settings of the limiter, as in FXMASTERINGLIMITER_PARAMETERS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimiterParameters {
    /// Release time in milliseconds.
    pub release: u32,
    /// Loudness threshold of the limiter.
    pub loudness: u32,
}

impl Default for LimiterParameters {
    /// The published default values.
    fn default() -> Self {
        Self {
            release: 6,
            loudness: 1_000,
        }
    }
}

impl LimiterParameters {
    /// The size of the packed public structure in bytes.
    pub const SIZE: usize = 8;

    /// Decodes the packed public structure. Ranges are checked separately.
    pub fn parse(bytes: &[u8; Self::SIZE]) -> Self {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("in range"));
        Self {
            release: word(0),
            loudness: word(4),
        }
    }

    /// Encodes the packed public structure.
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[..4].copy_from_slice(&self.release.to_le_bytes());
        bytes[4..].copy_from_slice(&self.loudness.to_le_bytes());
        bytes
    }

    /// Validates the documented parameter ranges.
    pub fn validate(&self) -> Result<(), Error> {
        if !(MIN_RELEASE..=MAX_RELEASE).contains(&self.release)
            || !(MIN_LOUDNESS..=MAX_LOUDNESS).contains(&self.loudness)
        {
            return Err(Error::InvalidArg("the limiter parameters are out of range"));
        }
        Ok(())
    }
}

/// The processing memory of one limiter instance.
#[derive(Clone)]
pub(crate) struct Limiter {
    rate: u32,
    channels: usize,
    gain: f64,
}

impl Limiter {
    pub fn new(rate: u32, channels: usize) -> Limiter {
        Limiter {
            rate,
            channels,
            gain: 1.0,
        }
    }

    pub fn matches(&self, rate: u32, channels: usize) -> bool {
        self.rate == rate && self.channels == channels
    }

    /// Runs the limiter over interleaved frames in place. The loudness
    /// threshold is the documented value scaled to the unit peak: one
    /// thousand is full scale. The gain drops instantly when a peak exceeds
    /// the threshold and returns to unity over the release time.
    pub fn process(&mut self, parameters: &LimiterParameters, signal: &mut [f64]) {
        let threshold = f64::from(parameters.loudness) / 1000.0;
        // Gain recovery per frame: from zero to unity in the release time.
        let recovery = 1000.0 / (f64::from(parameters.release) * f64::from(self.rate));
        for frame in signal.chunks_exact_mut(self.channels) {
            let peak = frame
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0f64, f64::max);
            if peak * self.gain > threshold && peak > 0.0 {
                self.gain = threshold / peak;
            } else {
                self.gain = (self.gain + recovery).min(1.0);
            }
            for sample in frame.iter_mut() {
                *sample = (*sample * self.gain).clamp(-1.0, 1.0);
            }
        }
    }

    /// Whether the gain is still recovering.
    pub fn is_ringing(&self) -> bool {
        self.gain < 1.0
    }
}
