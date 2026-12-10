// SPDX-License-Identifier: GPL-3.0-or-later

//! Speaker layouts from `dwChannelMask` and the mixing matrix between them.
//!
//! The masks and the channel order follow the `WAVE_FORMATEXTENSIBLE`
//! description on Microsoft Learn. A 5.1 stream is ordered front left, front
//! right, front centre, low-frequency, back left, back right. A 7.1 stream
//! adds side left and side right at the end.
//!
//! The downmix is a plain arithmetic rule that this crate documents: the
//! centre and one surround pair are summed at -3.02 dB (1/√2), the low
//! frequency channel is discarded, and no automatic gain normalisation is
//! applied. A caller that needs a different rule builds its own matrix with
//! [`mix_interleaved`].

use crate::CodecError;

/// `SPEAKER_FRONT_LEFT`.
pub const SPEAKER_FRONT_LEFT: u32 = 0x1;
/// `SPEAKER_FRONT_RIGHT`.
pub const SPEAKER_FRONT_RIGHT: u32 = 0x2;
/// `SPEAKER_FRONT_CENTER`.
pub const SPEAKER_FRONT_CENTER: u32 = 0x4;
/// `SPEAKER_LOW_FREQUENCY`.
pub const SPEAKER_LOW_FREQUENCY: u32 = 0x8;
/// `SPEAKER_BACK_LEFT`.
pub const SPEAKER_BACK_LEFT: u32 = 0x10;
/// `SPEAKER_BACK_RIGHT`.
pub const SPEAKER_BACK_RIGHT: u32 = 0x20;
/// `SPEAKER_SIDE_LEFT`.
pub const SPEAKER_SIDE_LEFT: u32 = 0x200;
/// `SPEAKER_SIDE_RIGHT`.
pub const SPEAKER_SIDE_RIGHT: u32 = 0x400;

/// Weight used for centre and surround contributions in the downmix.
const MIX_HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// A speaker layout this crate models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLayout {
    /// One channel with no named speaker.
    Mono,
    /// Front left and front right.
    Stereo,
    /// Front left, front right, front centre, low frequency, back left and
    /// back right (`0x3F`).
    FiveOne,
    /// The 5.1 layout plus side left and side right (`0x63F`).
    SevenOne,
}

impl ChannelLayout {
    /// The `dwChannelMask` for this layout. Mono has no standard mask, so it
    /// reports the front-centre bit alone.
    pub const fn mask(self) -> u32 {
        match self {
            Self::Mono => SPEAKER_FRONT_CENTER,
            Self::Stereo => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
            Self::FiveOne => {
                SPEAKER_FRONT_LEFT
                    | SPEAKER_FRONT_RIGHT
                    | SPEAKER_FRONT_CENTER
                    | SPEAKER_LOW_FREQUENCY
                    | SPEAKER_BACK_LEFT
                    | SPEAKER_BACK_RIGHT
            }
            Self::SevenOne => {
                SPEAKER_FRONT_LEFT
                    | SPEAKER_FRONT_RIGHT
                    | SPEAKER_FRONT_CENTER
                    | SPEAKER_LOW_FREQUENCY
                    | SPEAKER_BACK_LEFT
                    | SPEAKER_BACK_RIGHT
                    | SPEAKER_SIDE_LEFT
                    | SPEAKER_SIDE_RIGHT
            }
        }
    }

    /// Number of interleaved channels in this layout.
    pub const fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
            Self::FiveOne => 6,
            Self::SevenOne => 8,
        }
    }

    /// The layout named by a channel mask and channel count.
    ///
    /// A mono stream is accepted with an absent or front-centre mask, and a
    /// stereo stream with an absent or front-left/front-right mask, because
    /// both forms appear in wave headers. Other masks are refused.
    pub fn from_mask(mask: u32, channels: u16) -> Result<Self, CodecError> {
        let layout = match (channels, mask) {
            (1, 0 | SPEAKER_FRONT_CENTER) => Self::Mono,
            (2, 0 | 0x3) => Self::Stereo,
            (6, 0x3F) => Self::FiveOne,
            (8, 0x63F) => Self::SevenOne,
            _ => {
                return Err(CodecError::Unsupported(
                    "the channel count and dwChannelMask pair is not modelled",
                ));
            }
        };
        Ok(layout)
    }
}

/// Build the row-major mixing matrix from one layout to another.
///
/// Row `to` and column `from` hold the weight of one source channel in one
/// destination channel, in interleaved order. The matrix is the one described
/// in the module documentation.
pub fn conversion_matrix(from: ChannelLayout, to: ChannelLayout) -> Vec<f32> {
    let sources = from.channels();
    let mut matrix = vec![0.0; to.channels() * sources];
    let mut put = |row: usize, column: usize, weight: f32| {
        matrix[row * sources + column] = weight;
    };
    match (from, to) {
        (ChannelLayout::Mono, ChannelLayout::Mono) => put(0, 0, 1.0),
        (ChannelLayout::Mono, _) => {
            put(0, 0, 1.0);
            put(1, 0, 1.0);
        }
        (ChannelLayout::Stereo, ChannelLayout::Mono) => {
            put(0, 0, 0.5);
            put(0, 1, 0.5);
        }
        (ChannelLayout::Stereo, ChannelLayout::Stereo) => {
            put(0, 0, 1.0);
            put(1, 1, 1.0);
        }
        (ChannelLayout::Stereo, _) => {
            put(0, 0, 1.0);
            put(1, 1, 1.0);
        }
        (ChannelLayout::FiveOne, ChannelLayout::Mono) => {
            mono_from_matrix(
                &mut put,
                &[
                    (0, 1.0),
                    (1, 1.0),
                    (2, MIX_HALF_POWER),
                    (4, MIX_HALF_POWER),
                    (5, MIX_HALF_POWER),
                ],
            );
        }
        (ChannelLayout::FiveOne, ChannelLayout::Stereo) => {
            put(0, 0, 1.0);
            put(0, 2, MIX_HALF_POWER);
            put(0, 4, MIX_HALF_POWER);
            put(1, 1, 1.0);
            put(1, 2, MIX_HALF_POWER);
            put(1, 5, MIX_HALF_POWER);
        }
        (ChannelLayout::FiveOne, ChannelLayout::FiveOne) => diag(&mut put, sources),
        (ChannelLayout::FiveOne, ChannelLayout::SevenOne) => {
            diag(&mut put, sources);
        }
        (ChannelLayout::SevenOne, ChannelLayout::Mono) => {
            mono_from_matrix(
                &mut put,
                &[
                    (0, 1.0),
                    (1, 1.0),
                    (2, MIX_HALF_POWER),
                    (4, MIX_HALF_POWER),
                    (5, MIX_HALF_POWER),
                    (6, 0.5),
                    (7, 0.5),
                ],
            );
        }
        (ChannelLayout::SevenOne, ChannelLayout::Stereo) => {
            put(0, 0, 1.0);
            put(0, 2, MIX_HALF_POWER);
            put(0, 4, MIX_HALF_POWER);
            put(0, 6, MIX_HALF_POWER * 0.5);
            put(1, 1, 1.0);
            put(1, 2, MIX_HALF_POWER);
            put(1, 5, MIX_HALF_POWER);
            put(1, 7, MIX_HALF_POWER * 0.5);
        }
        (ChannelLayout::SevenOne, ChannelLayout::FiveOne) => {
            put(0, 0, 1.0);
            put(1, 1, 1.0);
            put(2, 2, 1.0);
            put(3, 3, 1.0);
            put(4, 4, 1.0);
            put(4, 6, MIX_HALF_POWER);
            put(5, 5, 1.0);
            put(5, 7, MIX_HALF_POWER);
        }
        (ChannelLayout::SevenOne, ChannelLayout::SevenOne) => diag(&mut put, sources),
    }
    matrix
}

/// Mix interleaved frames from one layout to another through the documented
/// matrix and append the result to `out`.
pub fn mix_interleaved(
    samples: &[f32],
    from: ChannelLayout,
    to: ChannelLayout,
    out: &mut Vec<f32>,
) -> Result<(), CodecError> {
    let sources = from.channels();
    if !samples.len().is_multiple_of(sources) {
        return Err(CodecError::Format(
            "the sample count is not a whole number of frames",
        ));
    }
    let matrix = conversion_matrix(from, to);
    let destinations = to.channels();
    out.reserve(samples.len() / sources * destinations);
    for frame in samples.chunks_exact(sources) {
        for row in 0..destinations {
            let weights = &matrix[row * sources..(row + 1) * sources];
            let mut value = 0.0;
            for (&weight, &sample) in weights.iter().zip(frame) {
                value += weight * sample;
            }
            out.push(value);
        }
    }
    Ok(())
}

fn diag(put: &mut impl FnMut(usize, usize, f32), channels: usize) {
    for channel in 0..channels {
        put(channel, channel, 1.0);
    }
}

fn mono_from_matrix(put: &mut impl FnMut(usize, usize, f32), weights: &[(usize, f32)]) {
    let total: f32 = weights.iter().map(|(_, weight)| *weight).sum();
    for &(channel, weight) in weights {
        put(0, channel, weight / total);
    }
}
