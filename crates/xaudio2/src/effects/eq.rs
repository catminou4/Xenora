// SPDX-License-Identifier: GPL-3.0-or-later

//! The FXEQ four band equalizer: public parameters and an original cascade of
//! peaking biquads.
//!
//! The parameter names, ranges and units follow the public FXEQ_PARAMETERS
//! documentation. The signal processing is a Xenora design: one peaking
//! biquad section per band using the textbook bandwidth-in-octaves
//! coefficient relations. It does not reproduce the output of any other
//! equalizer.

use crate::hresult::Error;

/// Slowest supported input rate of the public documentation.
pub const MIN_FRAMERATE: u32 = 22_000;
/// Fastest supported input rate of the public documentation.
pub const MAX_FRAMERATE: u32 = 48_000;

const MIN_FREQUENCY_CENTER: f32 = 20.0;
const MAX_FREQUENCY_CENTER: f32 = 20_000.0;
const MIN_GAIN: f32 = 0.126;
const MAX_GAIN: f32 = 7.94;
const MIN_BANDWIDTH: f32 = 0.1;
const MAX_BANDWIDTH: f32 = 2.0;

/// The settings of the equalizer, as in FXEQ_PARAMETERS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqParameters {
    /// Center frequency, gain and bandwidth of each of the four bands.
    pub bands: [[f32; 3]; 4],
}

impl Default for EqParameters {
    /// The published default values: 100, 800, 2000 and 10000 hertz, unity
    /// gain, bandwidth one octave.
    fn default() -> Self {
        Self {
            bands: [
                [100.0, 1.0, 1.0],
                [800.0, 1.0, 1.0],
                [2_000.0, 1.0, 1.0],
                [10_000.0, 1.0, 1.0],
            ],
        }
    }
}

impl EqParameters {
    /// The size of the packed public structure in bytes.
    pub const SIZE: usize = 48;

    /// Decodes the packed public structure. Ranges are checked separately.
    pub fn parse(bytes: &[u8; Self::SIZE]) -> Self {
        let float = |at: usize| {
            f32::from_bits(u32::from_le_bytes(
                bytes[at..at + 4].try_into().expect("in range"),
            ))
        };
        let mut bands = [[0.0; 3]; 4];
        for (band, entry) in bands.iter_mut().enumerate() {
            *entry = [float(band * 12), float(band * 12 + 4), float(band * 12 + 8)];
        }
        Self { bands }
    }

    /// Encodes the packed public structure.
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        for (band, entry) in self.bands.iter().enumerate() {
            for (field, value) in entry.iter().enumerate() {
                bytes[band * 12 + field * 4..band * 12 + field * 4 + 4]
                    .copy_from_slice(&value.to_le_bytes());
            }
        }
        bytes
    }

    /// Validates the documented parameter ranges.
    pub fn validate(&self) -> Result<(), Error> {
        for [center, gain, bandwidth] in self.bands {
            if !center.is_finite()
                || !(MIN_FREQUENCY_CENTER..=MAX_FREQUENCY_CENTER).contains(&center)
                || !gain.is_finite()
                || !(MIN_GAIN..=MAX_GAIN).contains(&gain)
                || !bandwidth.is_finite()
                || !(MIN_BANDWIDTH..=MAX_BANDWIDTH).contains(&bandwidth)
            {
                return Err(Error::InvalidArg(
                    "the equalizer frequencies, gains or bandwidths are out of range",
                ));
            }
        }
        Ok(())
    }
}

/// One biquad section: coefficients and the two delays of one channel.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    /// The peaking coefficients of one band: the amplitude gain at the center
    /// frequency is `gain`, with `bandwidth` in octaves.
    fn peaking(rate: u32, center: f32, gain: f32, bandwidth: f32) -> Biquad {
        let omega = 2.0 * std::f64::consts::PI * f64::from(center) / f64::from(rate);
        let sine = omega.sin();
        // Bandwidth in octaves, the textbook hyperbolic relation.
        let alpha =
            sine * (std::f64::consts::LN_2 / 2.0 * f64::from(bandwidth) * omega / sine).sinh();
        // The documented gain is the linear amplitude ratio at the center
        // frequency. The cookbook coefficients square their gain constant at
        // the center frequency, so the constant is the square root of the
        // documented gain.
        let a = f64::from(gain).sqrt();
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * omega.cos();
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * omega.cos();
        let a2 = 1.0 - alpha / a;
        Biquad {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn step(&mut self, input: f64) -> f64 {
        let output = self.b0 * input + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }
}

/// The processing memory of one equalizer instance.
#[derive(Clone)]
pub(crate) struct Eq {
    rate: u32,
    channels: usize,
    sections: Vec<[Biquad; 4]>,
    parameters: [u8; EqParameters::SIZE],
}

impl Eq {
    pub fn new(rate: u32, channels: usize, parameters: &EqParameters) -> Eq {
        let mut sections = Vec::with_capacity(channels);
        for _ in 0..channels {
            sections.push([
                Biquad::peaking(
                    rate,
                    parameters.bands[0][0],
                    parameters.bands[0][1],
                    parameters.bands[0][2],
                ),
                Biquad::peaking(
                    rate,
                    parameters.bands[1][0],
                    parameters.bands[1][1],
                    parameters.bands[1][2],
                ),
                Biquad::peaking(
                    rate,
                    parameters.bands[2][0],
                    parameters.bands[2][1],
                    parameters.bands[2][2],
                ),
                Biquad::peaking(
                    rate,
                    parameters.bands[3][0],
                    parameters.bands[3][1],
                    parameters.bands[3][2],
                ),
            ]);
        }
        Eq {
            rate,
            channels,
            sections,
            parameters: parameters.encode(),
        }
    }

    /// Whether the memory matches the processing configuration.
    pub fn matches(&self, rate: u32, channels: usize, parameters: &EqParameters) -> bool {
        self.rate == rate && self.channels == channels && self.parameters == parameters.encode()
    }

    /// Runs the four sections over interleaved frames in place.
    pub fn process(&mut self, signal: &mut [f64]) {
        for frame in signal.chunks_exact_mut(self.channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                let mut value = *sample;
                for section in &mut self.sections[channel] {
                    value = section.step(value);
                }
                *sample = value;
            }
        }
    }
}
