// SPDX-License-Identifier: GPL-3.0-or-later

//! Inverse type-IV cosine transform and variable-size lapped reconstruction.

use super::XmaDecodeError;
use std::f64::consts::PI;

#[derive(Clone)]
pub(super) struct Overlap {
    history: Vec<f32>,
    pcm_bits: u8,
    previous: usize,
}

impl Overlap {
    pub(super) fn new(frame: usize, pcm_bits: u8) -> Self {
        Self {
            history: vec![0.; frame / 2],
            pcm_bits,
            previous: frame,
        }
    }

    pub(super) fn tail(&self) -> &[f32] {
        &self.history
    }

    pub(super) fn synthesize(&mut self, blocks: &[Vec<f32>]) -> Result<Vec<f32>, XmaDecodeError> {
        let history = self.history.len();
        let frame = history * 2;
        let mut work = vec![0.; frame + history];
        work[..history].copy_from_slice(&self.history);
        let mut cursor = history;
        let mut previous = self.previous;
        for spectrum in blocks {
            let length = spectrum.len();
            if !(64..=frame).contains(&length)
                || !length.is_power_of_two()
                || cursor + length > work.len()
            {
                return Err(XmaDecodeError::InvalidFrame("invalid transform partition"));
            }
            let half = inverse_half(spectrum, self.pcm_bits)?;
            work[cursor..cursor + length].copy_from_slice(&half);

            // The transition is centered between consecutive half transforms.
            // Only the minimum block length overlaps; the longer side's
            // non-overlapping samples retain unit gain.
            let overlap = previous.min(length);
            let start = cursor - overlap / 2;
            for offset in 0..overlap / 2 {
                let left = start + offset;
                let right = start + overlap - 1 - offset;
                let (sin, cos) = (PI * (offset as f64 + 0.5) / (2 * overlap) as f64).sin_cos();
                let previous = f64::from(work[left]);
                let next = f64::from(work[right]);
                work[left] = (previous * cos - next * sin) as f32;
                work[right] = (previous * sin + next * cos) as f32;
            }
            previous = length;
            cursor += length;
        }
        if cursor != work.len() || work.iter().any(|value| !value.is_finite()) {
            return Err(XmaDecodeError::InvalidFrame(
                "incomplete or non-finite transform output",
            ));
        }
        self.history.copy_from_slice(&work[frame..]);
        self.previous = previous;
        work.truncate(frame);
        Ok(work)
    }
}

#[derive(Clone, Copy, Default)]
struct Complex {
    real: f64,
    imag: f64,
}

impl Complex {
    fn phase(radians: f64) -> Self {
        let (imag, real) = radians.sin_cos();
        Self { real, imag }
    }

    fn multiply(self, rhs: Self) -> Self {
        Self {
            real: self.real * rhs.real - self.imag * rhs.imag,
            imag: self.real * rhs.imag + self.imag * rhs.real,
        }
    }
}

// Evaluate the type-IV cosine sum with a zero-padded 2N-point positive DFT.
// cos(pi/N * (m+1/2)*(k+1/2)) is the real part of the DFT term
// after input phase pi*k/(2N) and output phase pi*(m+1/2)/(2N).
// XMA2 uses the reversed half-transform ordering and a 16-bit PCM scale.
fn inverse_half(spectrum: &[f32], pcm_bits: u8) -> Result<Vec<f32>, XmaDecodeError> {
    let n = spectrum.len();
    if spectrum.iter().any(|value| !value.is_finite()) {
        return Err(XmaDecodeError::InvalidFrame(
            "non-finite spectral coefficient",
        ));
    }
    let size = n * 2;
    let phase = PI / size as f64;
    let mut values = vec![Complex::default(); size];
    for (k, value) in spectrum.iter().enumerate() {
        let rotation = Complex::phase(phase * k as f64);
        values[k] = Complex {
            real: f64::from(*value) * rotation.real,
            imag: f64::from(*value) * rotation.imag,
        };
    }
    // Radix-2 decimation in time. The largest working FFT is twice the configured frame length.
    let bits = size.ilog2();
    for k in 0..size {
        let reverse = k.reverse_bits() >> (usize::BITS - bits);
        if k < reverse {
            values.swap(k, reverse);
        }
    }
    let mut width = 2;
    while width <= size {
        let step = Complex::phase(2.0 * PI / width as f64);
        for group in values.chunks_exact_mut(width) {
            let (left, right) = group.split_at_mut(width / 2);
            let mut rotation = Complex { real: 1., imag: 0. };
            for (a, b) in left.iter_mut().zip(right) {
                let odd = b.multiply(rotation);
                let even = *a;
                *a = Complex {
                    real: even.real + odd.real,
                    imag: even.imag + odd.imag,
                };
                *b = Complex {
                    real: even.real - odd.real,
                    imag: even.imag - odd.imag,
                };
                rotation = rotation.multiply(step);
            }
        }
        width *= 2;
    }
    let scale = 2.0 / (n as f64 * 2_f64.powi(i32::from(pcm_bits) - 1));
    Ok((0..n)
        .rev()
        .map(|m| {
            (values[m]
                .multiply(Complex::phase(phase * (m as f64 + 0.5)))
                .real
                * scale) as f32
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_direct_cosine_sum_for_all_xma_block_sizes() {
        for n in [64, 128, 256, 512, 1024, 2048] {
            let spectrum: Vec<f32> = (0..n)
                .map(|k| ((k * 43 % 103) as f32 - 51.) * 1500.)
                .collect();
            let actual = inverse_half(&spectrum, 16).unwrap();
            for (i, value) in actual.iter().enumerate() {
                let reference = spectrum
                    .iter()
                    .enumerate()
                    .map(|(k, coeff)| {
                        f64::from(*coeff)
                            * (PI / n as f64 * (n as f64 - i as f64 - 0.5) * (k as f64 + 0.5)).cos()
                    })
                    .sum::<f64>()
                    * 2.
                    / (n as f64 * 32768.0);
                assert!((f64::from(*value) - reference).abs() < 2e-7);
            }
        }
    }
}
