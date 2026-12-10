// SPDX-License-Identifier: GPL-3.0-or-later

//! IMA/DVI ADPCM and Microsoft ADPCM block codecs.
//!
//! Block framing, header field order, nibble order and the two adaptation
//! tables follow the Microsoft "Multimedia Data Standards Update" (April
//! 1994), sections "Microsoft ADPCM" and "DVI ADPCM Wave Type", and the IMA
//! recommended practices that section reproduces.
//!
//! IMA ADPCM: each channel has a four-byte header (a 16-bit sample, a step
//! index and a reserved byte). The data then repeats four-byte words across
//! the channels, and each byte holds two codes with the low nibble first.
//!
//! Microsoft ADPCM: the header stores every channel's predictor byte, then
//! every channel's 16-bit step, then every channel's two 16-bit history
//! samples, `iSamp2` first. The data is a bit string in groups of
//! `4 * channels` bits, most significant nibble first, so one stereo byte
//! carries the left channel in its high nibble and the right channel in its
//! low nibble for the same frame.
//!
//! Both codecs are block codecs. A block is independent of the previous
//! block, so block decoding is also the streaming interface.

use crate::CodecError;

/// Largest valid IMA step index.
pub const IMA_MAX_STEP_INDEX: u8 = 88;

/// The fixed 89-entry IMA step table.
pub const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// The fixed 16-entry IMA index adjustment table.
pub const IMA_INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// The fixed 16-entry Microsoft ADPCM adaptation table.
pub const MS_ADAPTATION_TABLE: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
];

/// The seven standard Microsoft ADPCM predictor pairs, as signed 8.8 values.
pub const MS_STANDARD_COEFFICIENTS: [[i16; 2]; 7] = [
    [256, 0],
    [512, -256],
    [0, 0],
    [192, 64],
    [240, 0],
    [460, -208],
    [392, -232],
];

/// Smallest Microsoft ADPCM quantisation step the specification permits.
const MS_MIN_DELTA: i64 = 16;

/// Largest Microsoft ADPCM quantisation step this model keeps.
///
/// The specification clamps only the lower bound. A crafted block can triple
/// the step on every sample, which would overflow any fixed-width integer, so
/// this model saturates the step at 2^40. No block produced by a conforming
/// encoder comes near that value: the saturation is a documented resource
/// bound, not a rule of the format.
const MS_MAX_DELTA: i64 = 1 << 40;

/// Per-channel IMA ADPCM state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImaChannel {
    predictor: i32,
    step_index: u8,
}

impl ImaChannel {
    /// Start a channel from a block header sample and step index. The step
    /// index must be at most [`IMA_MAX_STEP_INDEX`].
    pub fn new(predictor: i16, step_index: u8) -> Result<Self, CodecError> {
        if step_index > IMA_MAX_STEP_INDEX {
            return Err(CodecError::Format(
                "the IMA step index is above the table limit",
            ));
        }
        Ok(Self {
            predictor: i32::from(predictor),
            step_index,
        })
    }

    /// The current reconstructed sample.
    pub const fn predictor(self) -> i16 {
        self.predictor as i16
    }

    /// The current step table index.
    pub const fn step_index(self) -> u8 {
        self.step_index
    }

    /// Decode one four-bit code and advance the state.
    pub fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let nibble = nibble & 0xF;
        let step = IMA_STEP_TABLE[usize::from(self.step_index)];
        let mut difference = step >> 3;
        if nibble & 1 != 0 {
            difference += step >> 2;
        }
        if nibble & 2 != 0 {
            difference += step >> 1;
        }
        if nibble & 4 != 0 {
            difference += step;
        }
        if nibble & 8 == 0 {
            self.predictor += difference;
        } else {
            self.predictor -= difference;
        }
        self.predictor = self.predictor.clamp(-32_768, 32_767);
        let index = i32::from(self.step_index) + i32::from(IMA_INDEX_TABLE[usize::from(nibble)]);
        self.step_index = index.clamp(0, i32::from(IMA_MAX_STEP_INDEX)) as u8;
        self.predictor as i16
    }

    /// Encode one sample as a four-bit code and advance the state by the
    /// reconstruction the decoder will perform.
    pub fn encode_sample(&mut self, sample: i16) -> u8 {
        let step = IMA_STEP_TABLE[usize::from(self.step_index)];
        let difference = i32::from(sample) - self.predictor;
        let mut code = 0u8;
        let mut difference = if difference < 0 {
            code |= 8;
            -difference
        } else {
            difference
        };
        if difference >= step {
            code |= 4;
            difference -= step;
        }
        if difference >= step >> 1 {
            code |= 2;
            difference -= step >> 1;
        }
        if difference >= step >> 2 {
            code |= 1;
        }
        self.decode_nibble(code);
        code
    }
}

/// Per-channel Microsoft ADPCM state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsChannel {
    coefficients: [i16; 2],
    delta: i64,
    sample1: i32,
    sample2: i32,
}

impl MsChannel {
    /// Start a channel from a block header. `delta` is the 16-bit step field;
    /// values below 16 are refused, as the format requires.
    pub fn new(
        coefficients: [i16; 2],
        delta: u16,
        sample1: i16,
        sample2: i16,
    ) -> Result<Self, CodecError> {
        if delta < MS_MIN_DELTA as u16 {
            return Err(CodecError::Format(
                "the Microsoft ADPCM step is below the minimum",
            ));
        }
        Ok(Self {
            coefficients,
            delta: i64::from(delta),
            sample1: i32::from(sample1),
            sample2: i32::from(sample2),
        })
    }

    /// Replace the predictor pair used by this channel.
    pub fn set_coefficients(&mut self, coefficients: [i16; 2]) {
        self.coefficients = coefficients;
    }

    /// The prediction for the next sample, before the code is applied.
    pub fn prediction(self) -> i32 {
        let first = i64::from(self.sample1) * i64::from(self.coefficients[0]);
        let second = i64::from(self.sample2) * i64::from(self.coefficients[1]);
        ((first + second) / 256) as i32
    }

    /// Decode one four-bit code and advance the state.
    pub fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let nibble = nibble & 0xF;
        let error = if nibble >= 8 {
            i64::from(nibble) - 16
        } else {
            i64::from(nibble)
        };
        let sample = (i64::from(self.prediction()) + self.delta * error).clamp(-32_768, 32_767);
        self.sample2 = self.sample1;
        self.sample1 = sample as i32;
        let adapted = self.delta * i64::from(MS_ADAPTATION_TABLE[usize::from(nibble)]) / 256;
        self.delta = adapted.clamp(MS_MIN_DELTA, MS_MAX_DELTA);
        sample as i16
    }

    /// Encode one sample as a four-bit code and advance the state by the
    /// reconstruction the decoder will perform.
    pub fn encode_sample(&mut self, sample: i16) -> u8 {
        let error = (f64::from(sample) - f64::from(self.prediction())) / self.delta as f64;
        let code = error.round().clamp(-8.0, 7.0) as i32 as u8 & 0xF;
        self.decode_nibble(code);
        code
    }
}

/// Decoded frames in one IMA ADPCM block of `block_align` bytes.
///
/// The framing needs a whole four-byte word per channel, so a block is
/// `4 * channels` header bytes plus a positive multiple of `4 * channels`
/// data bytes.
pub fn ima_samples_per_block(block_align: usize, channels: usize) -> Result<usize, CodecError> {
    if channels == 0 || channels > 8 {
        return Err(CodecError::Unsupported(
            "IMA ADPCM channel counts above eight are not modelled",
        ));
    }
    let header = 4 * channels;
    let data = block_align.checked_sub(header).ok_or(CodecError::Format(
        "an IMA ADPCM block is shorter than its headers",
    ))?;
    if data == 0 || !data.is_multiple_of(header) {
        return Err(CodecError::Format(
            "an IMA ADPCM block needs whole four-byte words per channel",
        ));
    }
    Ok(1 + data * 2 / channels)
}

/// Decode one complete IMA ADPCM block and append interleaved 16-bit samples.
pub fn decode_ima_block(
    block: &[u8],
    channels: usize,
    out: &mut Vec<i16>,
) -> Result<(), CodecError> {
    let frames = ima_samples_per_block(block.len(), channels)?;
    let header = 4 * channels;
    let mut state = Vec::with_capacity(channels);
    for channel in 0..channels {
        let start = channel * 4;
        let predictor = i16::from_le_bytes([block[start], block[start + 1]]);
        state.push(ImaChannel::new(predictor, block[start + 2])?);
    }
    let start = out.len();
    out.resize(start + frames * channels, 0);
    for (channel, channel_state) in state.iter().enumerate() {
        out[start + channel] = channel_state.predictor();
    }
    let data = &block[header..];
    let words = data.len() / header;
    for word_index in 0..words {
        for channel in 0..channels {
            let at = word_index * header + channel * 4;
            for (byte_index, byte) in data[at..at + 4].iter().enumerate() {
                for (nibble_index, nibble) in [byte & 0xF, byte >> 4].iter().enumerate() {
                    let frame = 1 + word_index * 8 + byte_index * 2 + nibble_index;
                    out[start + frame * channels + channel] = state[channel].decode_nibble(*nibble);
                }
            }
        }
    }
    Ok(())
}

/// Encode one IMA ADPCM block and append it to `out`.
///
/// `samples` holds exactly [`ima_samples_per_block`] frames of interleaved
/// 16-bit samples. The first sample of each channel becomes the header sample,
/// and the encoder searches all 89 step indices for the one that minimises the
/// block's squared error. The caller chooses the block size; this function
/// does not carry state between blocks.
pub fn encode_ima_block(
    samples: &[i16],
    channels: usize,
    block_align: usize,
    out: &mut Vec<u8>,
) -> Result<(), CodecError> {
    let frames = ima_samples_per_block(block_align, channels)?;
    if samples.len() != frames * channels {
        return Err(CodecError::Format(
            "an IMA ADPCM block needs exactly its sample count",
        ));
    }
    let start = out.len();
    out.resize(start + block_align, 0);
    let mut state = Vec::with_capacity(channels);
    for channel in 0..channels {
        let header = start + channel * 4;
        let predictor = samples[channel];
        let index = best_ima_step_index(samples, channels, channel, predictor);
        out[header..header + 2].copy_from_slice(&predictor.to_le_bytes());
        out[header + 2] = index;
        out[header + 3] = 0;
        state.push(
            ImaChannel::new(predictor, index)
                .map_err(|_| CodecError::Format("the IMA step index search failed"))?,
        );
    }
    let header = 4 * channels;
    let words = block_align / header - 1;
    for word_index in 0..words {
        for channel in 0..channels {
            let at = start + header * (1 + word_index) + channel * 4;
            for byte_index in 0..4 {
                let frame = 1 + word_index * 8 + byte_index * 2;
                let low = state[channel].encode_sample(samples[frame * channels + channel]);
                let high = state[channel].encode_sample(samples[(frame + 1) * channels + channel]);
                out[at + byte_index] = low | (high << 4);
            }
        }
    }
    Ok(())
}

/// The step index that gives the lowest squared error for one channel. The
/// predictor is the block's first sample, which the caller already chose.
fn best_ima_step_index(samples: &[i16], channels: usize, channel: usize, predictor: i16) -> u8 {
    let frames = samples.len() / channels;
    let mut best = (u64::MAX, 0u8);
    for index in 0..=IMA_MAX_STEP_INDEX {
        let mut state = ImaChannel {
            predictor: i32::from(predictor),
            step_index: index,
        };
        let mut error = 0u64;
        for frame in 1..frames {
            let sample = samples[frame * channels + channel];
            state.encode_sample(sample);
            let delta = i64::from(state.predictor()) - i64::from(sample);
            error += (delta * delta) as u64;
        }
        if error < best.0 {
            best = (error, index);
        }
    }
    best.1
}

/// Decoded frames in one Microsoft ADPCM block of `block_align` bytes.
pub fn ms_samples_per_block(block_align: usize, channels: usize) -> Result<usize, CodecError> {
    if !(1..=2).contains(&channels) {
        return Err(CodecError::Unsupported(
            "Microsoft ADPCM channel counts above two are not modelled",
        ));
    }
    let header = 7 * channels;
    let data = block_align.checked_sub(header).ok_or(CodecError::Format(
        "a Microsoft ADPCM block is shorter than its headers",
    ))?;
    let bits = data * 8;
    if data == 0 || !bits.is_multiple_of(4 * channels) {
        return Err(CodecError::Format(
            "a Microsoft ADPCM block needs whole four-bit groups per channel",
        ));
    }
    Ok(2 + bits / (4 * channels))
}

/// Decode one complete Microsoft ADPCM block and append interleaved 16-bit
/// samples. The predictor pairs come from the format header; the block header
/// chooses one pair per channel.
pub fn decode_ms_block(
    block: &[u8],
    channels: usize,
    coefficients: &[[i16; 2]; 7],
    out: &mut Vec<i16>,
) -> Result<(), CodecError> {
    let frames = ms_samples_per_block(block.len(), channels)?;
    let mut state = Vec::with_capacity(channels);
    for channel in 0..channels {
        let pair = usize::from(block[channel]);
        let selected = *coefficients
            .get(pair)
            .ok_or(CodecError::Format("the ADPCM predictor index is invalid"))?;
        let delta = u16::from_le_bytes([
            block[channels + channel * 2],
            block[channels + channel * 2 + 1],
        ]);
        let sample1 = i16::from_le_bytes([
            block[3 * channels + channel * 2],
            block[3 * channels + channel * 2 + 1],
        ]);
        let sample2 = i16::from_le_bytes([
            block[5 * channels + channel * 2],
            block[5 * channels + channel * 2 + 1],
        ]);
        state.push(MsChannel::new(selected, delta, sample1, sample2)?);
    }
    let start = out.len();
    out.resize(start + frames * channels, 0);
    for (channel, channel_state) in state.iter().enumerate() {
        out[start + channel] = channel_state.sample2 as i16;
        out[start + channels + channel] = channel_state.sample1 as i16;
    }
    let header = 7 * channels;
    let groups = (frames - 2) * channels;
    let mut group = 0usize;
    for byte in &block[header..] {
        for bit in [4u32, 0] {
            if group == groups {
                break;
            }
            let nibble = (byte >> bit) & 0xF;
            let channel = group % channels;
            let frame = 2 + group / channels;
            let sample = state[channel].decode_nibble(nibble);
            out[start + frame * channels + channel] = sample;
            group += 1;
        }
    }
    Ok(())
}

/// Encode one Microsoft ADPCM block and append it to `out`.
///
/// `samples` holds exactly [`ms_samples_per_block`] frames of interleaved
/// 16-bit samples, and `predictor` selects one pair from `coefficients`. The
/// initial quantisation step is the mean absolute difference of consecutive
/// samples, clamped to the 16-bit header field and to at least 16. Encoder
/// choices do not change the decoded stream beyond the codes written, so this
/// heuristic only affects quality.
pub fn encode_ms_block(
    samples: &[i16],
    channels: usize,
    coefficients: &[[i16; 2]; 7],
    predictor: usize,
    block_align: usize,
    out: &mut Vec<u8>,
) -> Result<(), CodecError> {
    let frames = ms_samples_per_block(block_align, channels)?;
    if samples.len() != frames * channels {
        return Err(CodecError::Format(
            "a Microsoft ADPCM block needs exactly its sample count",
        ));
    }
    let pair = *coefficients
        .get(predictor)
        .ok_or(CodecError::Format("the ADPCM predictor index is invalid"))?;
    let start = out.len();
    out.resize(start + block_align, 0);
    let mut state = Vec::with_capacity(channels);
    for channel in 0..channels {
        let delta = initial_ms_delta(samples, channels, channel);
        let sample1 = samples[channels + channel];
        let sample2 = samples[channel];
        let header = start;
        out[header + channel] = predictor as u8;
        out[header + channels + channel * 2..header + channels + channel * 2 + 2]
            .copy_from_slice(&delta.to_le_bytes());
        out[header + 3 * channels + channel * 2..header + 3 * channels + channel * 2 + 2]
            .copy_from_slice(&sample1.to_le_bytes());
        out[header + 5 * channels + channel * 2..header + 5 * channels + channel * 2 + 2]
            .copy_from_slice(&sample2.to_le_bytes());
        state.push(
            MsChannel::new(pair, delta, sample1, sample2)
                .map_err(|_| CodecError::Format("the ADPCM step is invalid"))?,
        );
    }
    let header = 7 * channels;
    let groups = (frames - 2) * channels;
    for group in 0..groups {
        let channel = group % channels;
        let frame = 2 + group / channels;
        let nibble = state[channel].encode_sample(samples[frame * channels + channel]);
        let bit = group * 4;
        out[start + header + bit / 8] |= nibble << (4 - bit % 8);
    }
    Ok(())
}

fn initial_ms_delta(samples: &[i16], channels: usize, channel: usize) -> u16 {
    let frames = samples.len() / channels;
    let mut total = 0u64;
    for frame in 1..frames {
        let previous = i64::from(samples[(frame - 1) * channels + channel]);
        let current = i64::from(samples[frame * channels + channel]);
        total += (current - previous).unsigned_abs();
    }
    let mean = if frames > 1 {
        total / (frames as u64 - 1)
    } else {
        0
    };
    mean.clamp(MS_MIN_DELTA as u64, u16::MAX as u64) as u16
}
