// SPDX-License-Identifier: GPL-3.0-or-later

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmEncoding {
    U8,
    I16,
    I24,
    I32,
    F32,
}

impl PcmEncoding {
    pub const fn bits(self) -> u16 {
        match self {
            Self::U8 => 8,
            Self::I16 => 16,
            Self::I24 => 24,
            Self::I32 | Self::F32 => 32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub channels: u16,
    pub sample_rate: u32,
    pub encoding: PcmEncoding,
}
impl PcmFormat {
    pub fn new(channels: u16, sample_rate: u32, encoding: PcmEncoding) -> Result<Self, Error> {
        if !matches!(channels, 1 | 2 | 6) || !(100..=200_000).contains(&sample_rate) {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            channels,
            sample_rate,
            encoding,
        })
    }

    pub const fn block_align(self) -> usize {
        self.channels as usize * self.encoding.bits() as usize / 8
    }

    pub(crate) fn validate(self) -> Result<(), Error> {
        Self::new(self.channels, self.sample_rate, self.encoding).map(|_| ())
    }
}

/// Decode a PCM frame to the stereo output bus. Six-channel frames have
/// canonical Windows order L, R, C, LFE, SL, SR. Center and surround
/// channels are mixed at -3 dB, with no LFE in the stereo downmix.
/// Output retains headroom for the caller's final mix clipping.
pub fn decode_frame(format: PcmFormat, frame: &[u8]) -> Result<[f32; 2], Error> {
    format.validate()?;
    if frame.len() != format.block_align() {
        return Err(Error::InvalidArgument);
    }
    let mut samples = [0.0; 6];
    for (sample, bytes) in samples
        .iter_mut()
        .zip(frame.chunks_exact(format.encoding.bits() as usize / 8))
    {
        *sample = match format.encoding {
            PcmEncoding::U8 => (f32::from(bytes[0]) - 128.0) / 128.0,
            PcmEncoding::I16 => f32::from(i16::from_le_bytes(bytes.try_into().unwrap())) / 32768.0,
            PcmEncoding::I24 => {
                let word = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]);
                word as f32 / 2147483648.0
            }
            PcmEncoding::I32 => i32::from_le_bytes(bytes.try_into().unwrap()) as f32 / 2147483648.0,
            PcmEncoding::F32 => {
                let value = f32::from_le_bytes(bytes.try_into().unwrap());
                if !value.is_finite() {
                    return Err(Error::InvalidArgument);
                }
                value.clamp(-1.0, 1.0)
            }
        };
    }
    let [left, right, center, _, surround_left, surround_right] = samples;
    let weight = std::f32::consts::FRAC_1_SQRT_2;
    Ok(match format.channels {
        1 => [left, left],
        2 => [left, right],
        6 => [
            left + weight * (center + surround_left),
            right + weight * (center + surround_right),
        ],
        _ => unreachable!("format validated"),
    })
}

/// Encode stereo capture into the requested PCM layout. In a six-channel
/// frame only the left and right front channels contain source data; the
/// center, LFE and surrounds contain the representation of silence.
pub fn encode_frame(format: PcmFormat, frame: [f32; 2], bytes: &mut [u8]) -> Result<(), Error> {
    format.validate()?;
    if bytes.len() != format.block_align() || frame.iter().any(|x| !x.is_finite()) {
        return Err(Error::InvalidArgument);
    }
    let samples = if format.channels == 1 {
        [
            ((f64::from(frame[0]) + f64::from(frame[1])) * 0.5) as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ]
    } else {
        [frame[0], frame[1], 0.0, 0.0, 0.0, 0.0]
    };
    for (sample, bytes) in samples
        .into_iter()
        .zip(bytes.chunks_exact_mut(format.encoding.bits() as usize / 8))
    {
        let x = f64::from(sample.clamp(-1.0, 1.0));
        match format.encoding {
            PcmEncoding::U8 => bytes[0] = (128.0 * (x + 1.0)).round().clamp(0.0, 255.0) as u8,
            PcmEncoding::I16 => {
                bytes.copy_from_slice(&((x * 32768.0).round() as i16).to_le_bytes())
            }
            PcmEncoding::I24 => {
                let word = (x * 8388608.0).round().clamp(-8388608.0, 8388607.0) as i32;
                bytes.copy_from_slice(&word.to_le_bytes()[..3]);
            }
            PcmEncoding::I32 => {
                bytes.copy_from_slice(&((x * 2147483648.0).round() as i32).to_le_bytes())
            }
            PcmEncoding::F32 => bytes.copy_from_slice(&(x as f32).to_le_bytes()),
        }
    }
    Ok(())
}
