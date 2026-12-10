// SPDX-License-Identifier: GPL-3.0-or-later

//! Frame parsing and subframe decoding, RFC 9639 sections 9.1 to 9.3.

use crate::flac::FlacError;
use crate::flac::bitreader::BitReader;
use crate::flac::crc::{crc8, crc16};
use crate::flac::metadata::StreamInfo;

/// The 15-bit frame sync code, including the mandatory zero reserved bit.
const FRAME_SYNC: u32 = 0x7FFC;

/// Sample rates named directly by the frame header sample rate bits.
const SAMPLE_RATES: [u32; 12] = [
    0, 88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000,
];

/// How a stream numbers its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockingStrategy {
    /// Every frame but the last has the same block size, and frames carry a
    /// frame number.
    Fixed,
    /// Frames may differ in size and carry the number of their first sample.
    Variable,
}

/// How the channels of a stereo frame are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelAssignment {
    /// One subframe per channel.
    Independent,
    /// First subframe left, second subframe left minus right.
    LeftSide,
    /// First subframe left minus right, second subframe right.
    RightSide,
    /// First subframe mid, second subframe the side difference.
    MidSide,
}

/// The decoded properties of one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    /// Fixed or variable block size numbering.
    pub blocking_strategy: BlockingStrategy,
    /// Interchannel samples in this frame.
    pub block_size: u32,
    /// Sample rate in hertz.
    pub sample_rate: u32,
    /// Number of channels.
    pub channels: u8,
    /// Stereo storage of the channels.
    pub channel_assignment: ChannelAssignment,
    /// Bits per sample of the audio.
    pub bits_per_sample: u8,
    /// Frame number or first sample number, as the header coded it.
    pub coded_number: u64,
    /// Interchannel sample index of this frame's first sample.
    pub first_sample: u64,
    /// Bytes this frame occupies, including the footer.
    pub frame_size: usize,
}

/// Reusable frame scratch state and stream counters.
pub(crate) struct FrameDecoder {
    channels: Vec<Vec<i64>>,
    residual: Vec<i32>,
    pub(crate) output: Vec<i32>,
    frames: u64,
    samples: u64,
    blocking: Option<BlockingStrategy>,
}

impl FrameDecoder {
    pub(crate) const fn new() -> Self {
        Self {
            channels: Vec::new(),
            residual: Vec::new(),
            output: Vec::new(),
            frames: 0,
            samples: 0,
            blocking: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.channels.clear();
        self.residual.clear();
        self.output.clear();
        self.frames = 0;
        self.samples = 0;
        self.blocking = None;
    }

    pub(crate) const fn frames_decoded(&self) -> u64 {
        self.frames
    }

    pub(crate) const fn samples_decoded(&self) -> u64 {
        self.samples
    }

    /// Decode the frame at the start of `input`, or report that more bytes are
    /// needed. The decoded PCM replaces `output`.
    pub(crate) fn decode(
        &mut self,
        input: &[u8],
        stream: &StreamInfo,
    ) -> Result<Option<FrameInfo>, FlacError> {
        let mut reader = BitReader::new(input);
        let header = match self.parse_header(&mut reader, input, stream)? {
            Some(header) => header,
            None => return Ok(None),
        };
        let block = header.block_size as usize;
        self.ensure(usize::from(header.channels), block);
        let crc_position = match self.decode_body(&mut reader, &header, input, block) {
            Ok(position) => position,
            Err(FlacError::Truncated) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.combine(
            header.channel_assignment,
            usize::from(header.channels),
            block,
        )?;
        self.emit(
            usize::from(header.channels),
            block,
            u32::from(header.bits_per_sample),
        )?;
        let frame_size = crc_position + 2;
        let info = FrameInfo {
            frame_size,
            first_sample: self.samples,
            ..header
        };
        self.frames += 1;
        self.samples += u64::from(info.block_size);
        Ok(Some(info))
    }

    /// Decode the subframes and check the frame CRC-16, returning the position
    /// of the trailing CRC word. An incomplete frame reports
    /// [`FlacError::Truncated`] so the caller can wait for more bytes.
    fn decode_body(
        &mut self,
        reader: &mut BitReader<'_>,
        header: &FrameInfo,
        input: &[u8],
        block: usize,
    ) -> Result<usize, FlacError> {
        for channel in 0..usize::from(header.channels) {
            let extra = match (header.channel_assignment, channel) {
                (ChannelAssignment::LeftSide, 1)
                | (ChannelAssignment::RightSide, 0)
                | (ChannelAssignment::MidSide, 1) => 1,
                _ => 0,
            };
            let subframe_bits = u32::from(header.bits_per_sample) + extra;
            let (channels, residual) = (&mut self.channels, &mut self.residual);
            decode_subframe(
                reader,
                block,
                subframe_bits,
                &mut channels[channel],
                residual,
            )?;
        }
        let padding = reader.bit_position() % 8;
        if padding != 0 && reader.read_bits(8 - padding as u32)? != 0 {
            return Err(FlacError::Format("the frame padding bits are not zero"));
        }
        let crc_position = reader.byte_position();
        let stored_crc = reader.read_bits(16)? as u16;
        if crc16(&input[..crc_position]) != stored_crc {
            return Err(FlacError::Format("the frame CRC-16 does not match"));
        }
        Ok(crc_position)
    }

    /// Parse and validate the frame header, or return `None` when the input
    /// ends before the header does.
    fn parse_header(
        &mut self,
        reader: &mut BitReader<'_>,
        input: &[u8],
        stream: &StreamInfo,
    ) -> Result<Option<FrameInfo>, FlacError> {
        let sync = match reader.read_bits(15) {
            Ok(sync) => sync,
            Err(FlacError::Truncated) => return Ok(None),
            Err(error) => return Err(error),
        };
        if sync != FRAME_SYNC {
            return Err(FlacError::Format("the frame sync code is invalid"));
        }
        let header = match self.parse_header_fields(reader, input, stream) {
            Ok(header) => header,
            Err(FlacError::Truncated) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(header))
    }

    fn parse_header_fields(
        &mut self,
        reader: &mut BitReader<'_>,
        input: &[u8],
        stream: &StreamInfo,
    ) -> Result<FrameInfo, FlacError> {
        let blocking_strategy = if reader.read_bits(1)? == 0 {
            BlockingStrategy::Fixed
        } else {
            BlockingStrategy::Variable
        };
        match self.blocking {
            Some(previous) if previous != blocking_strategy => {
                return Err(FlacError::Format("the blocking strategy changed"));
            }
            Some(_) => {}
            None => self.blocking = Some(blocking_strategy),
        }
        let block_code = reader.read_bits(4)?;
        let rate_code = reader.read_bits(4)?;
        let channel_code = reader.read_bits(4)?;
        let depth_code = reader.read_bits(3)?;
        if reader.read_bits(1)? != 0 {
            return Err(FlacError::Format("the frame header reserved bit is set"));
        }
        if rate_code == 0b1111 {
            return Err(FlacError::Format("the frame sample rate code is forbidden"));
        }
        let (channels, channel_assignment) = match channel_code {
            0..=7 => (channel_code as u8 + 1, ChannelAssignment::Independent),
            8 => (2, ChannelAssignment::LeftSide),
            9 => (2, ChannelAssignment::RightSide),
            10 => (2, ChannelAssignment::MidSide),
            _ => return Err(FlacError::Format("the channel assignment is reserved")),
        };
        if channels != stream.channels {
            return Err(FlacError::Format(
                "the frame channel count differs from the streaminfo channel count",
            ));
        }
        let bits_per_sample = match depth_code {
            0 => stream.bits_per_sample,
            1 => 8,
            2 => 12,
            3 => return Err(FlacError::Format("the frame bit depth code is reserved")),
            4 => 16,
            5 => 20,
            6 => 24,
            7 => 32,
            _ => unreachable!("three bits code at most seven"),
        };
        if bits_per_sample != stream.bits_per_sample || !(4..=32).contains(&bits_per_sample) {
            return Err(FlacError::Format(
                "the frame bit depth differs from the streaminfo bit depth",
            ));
        }
        let (coded_number, coded_bytes) = read_coded_number(reader)?;
        let block_size = match block_code {
            0 => return Err(FlacError::Format("the block size code is reserved")),
            1 => 192,
            2..=5 => 144u32 << block_code,
            6 => reader.read_bits(8)? + 1,
            7 => {
                let value = reader.read_bits(16)?;
                if value == 65_535 {
                    return Err(FlacError::Format("the block size 65536 is forbidden"));
                }
                value + 1
            }
            8..=15 => 1u32 << block_code,
            _ => unreachable!("four bits code at most fifteen"),
        };
        let sample_rate = match rate_code {
            0 => stream.sample_rate,
            12 => reader.read_bits(8)? * 1_000,
            13 => reader.read_bits(16)?,
            14 => reader.read_bits(16)? * 10,
            code => SAMPLE_RATES[code as usize],
        };
        if sample_rate == 0 {
            return Err(FlacError::Format("the frame sample rate is zero"));
        }
        if stream.sample_rate != 0 && sample_rate != stream.sample_rate {
            return Err(FlacError::Format(
                "the frame sample rate differs from the streaminfo sample rate",
            ));
        }
        match blocking_strategy {
            BlockingStrategy::Fixed => {
                if coded_bytes > 6 || coded_number > 0x7FFF_FFFF {
                    return Err(FlacError::Format("the frame number is too large"));
                }
                if coded_number != self.frames {
                    return Err(FlacError::Format(
                        "the frame number does not match the decoded frame count",
                    ));
                }
            }
            BlockingStrategy::Variable => {
                if coded_number > 0xF_FFFF_FFFF {
                    return Err(FlacError::Format("the sample number is too large"));
                }
                if coded_number != self.samples {
                    return Err(FlacError::Format(
                        "the sample number does not match the decoded sample count",
                    ));
                }
            }
        }
        if !reader.is_byte_aligned() {
            return Err(FlacError::Format("the frame header is not byte aligned"));
        }
        let crc_position = reader.byte_position();
        let stored_crc = reader.read_bits(8)? as u8;
        if crc8(&input[..crc_position]) != stored_crc {
            return Err(FlacError::Format("the frame header CRC-8 does not match"));
        }
        if u32::from(stream.max_block_size) < block_size {
            return Err(FlacError::Format(
                "the block size exceeds the streaminfo maximum",
            ));
        }
        if block_size < 16
            && stream.total_samples != 0
            && self.samples + u64::from(block_size) != stream.total_samples
        {
            return Err(FlacError::Format(
                "a block shorter than 16 samples is only valid as the last frame",
            ));
        }
        Ok(FrameInfo {
            blocking_strategy,
            block_size,
            sample_rate,
            channels,
            channel_assignment,
            bits_per_sample,
            coded_number,
            first_sample: 0,
            frame_size: 0,
        })
    }

    fn ensure(&mut self, channels: usize, block: usize) {
        if self.channels.len() < channels {
            self.channels.resize_with(channels, Vec::new);
        }
        for channel in &mut self.channels[..channels] {
            channel.clear();
            channel.resize(block, 0);
        }
        self.residual.clear();
        self.residual.resize(block, 0);
    }

    /// Undo the stereo decorrelation in place.
    fn combine(
        &mut self,
        assignment: ChannelAssignment,
        channels: usize,
        block: usize,
    ) -> Result<(), FlacError> {
        if channels == 1 {
            return Ok(());
        }
        let (first, rest) = self.channels.split_at_mut(1);
        let left = &mut first[0][..block];
        let right = &mut rest[0][..block];
        for index in 0..block {
            let a = left[index];
            let b = right[index];
            match assignment {
                ChannelAssignment::Independent => {}
                ChannelAssignment::LeftSide => {
                    left[index] = a;
                    right[index] = a - b;
                }
                ChannelAssignment::RightSide => {
                    left[index] = b + a;
                    right[index] = b;
                }
                ChannelAssignment::MidSide => {
                    let mid = (a << 1) | (b & 1);
                    left[index] = (mid + b) >> 1;
                    right[index] = (mid - b) >> 1;
                }
            }
        }
        Ok(())
    }

    /// Interleave the combined channels and check the declared bit depth.
    fn emit(&mut self, channels: usize, block: usize, bits: u32) -> Result<(), FlacError> {
        self.output.clear();
        self.output.resize(block * channels, 0);
        let limit = 1i64 << (bits - 1);
        let (minimum, maximum) = if bits >= 32 {
            (i64::from(i32::MIN), i64::from(i32::MAX))
        } else {
            (-limit, limit - 1)
        };
        for index in 0..block {
            for channel in 0..channels {
                let value = self.channels[channel][index];
                if value < minimum || value > maximum {
                    return Err(FlacError::Format(
                        "a decoded sample is outside the declared bit depth",
                    ));
                }
                self.output[index * channels + channel] = value as i32;
            }
        }
        Ok(())
    }
}

/// Read the UTF-8-like coded frame or sample number and its byte length.
fn read_coded_number(reader: &mut BitReader<'_>) -> Result<(u64, u32), FlacError> {
    let first = reader.read_bits(8)? as u8;
    let (continuations, mut value) = match first {
        0x00..=0x7F => (0u32, u64::from(first)),
        0xC0..=0xDF => (1, u64::from(first & 0x1F)),
        0xE0..=0xEF => (2, u64::from(first & 0x0F)),
        0xF0..=0xF7 => (3, u64::from(first & 0x07)),
        0xF8..=0xFB => (4, u64::from(first & 0x03)),
        0xFC..=0xFD => (5, u64::from(first & 0x01)),
        0xFE => (6, 0),
        _ => {
            return Err(FlacError::Format(
                "the coded number starts with a forbidden byte",
            ));
        }
    };
    let minimum = match continuations {
        0 => 0,
        1 => 0x80,
        2 => 0x800,
        3 => 0x1_0000,
        4 => 0x20_0000,
        5 => 0x400_0000,
        _ => 0x8000_0000,
    };
    for _ in 0..continuations {
        let byte = reader.read_bits(8)? as u8;
        if byte & 0xC0 != 0x80 {
            return Err(FlacError::Format(
                "a coded number continuation byte is invalid",
            ));
        }
        value = (value << 6) | u64::from(byte & 0x3F);
    }
    if value < minimum {
        return Err(FlacError::Format(
            "the coded number uses a longer form than necessary",
        ));
    }
    Ok((value, continuations + 1))
}

/// Decode one subframe into `samples`, which always holds `block` entries.
fn decode_subframe(
    reader: &mut BitReader<'_>,
    block: usize,
    bits: u32,
    samples: &mut [i64],
    residual: &mut [i32],
) -> Result<(), FlacError> {
    if reader.read_bits(1)? != 0 {
        return Err(FlacError::Format(
            "the subframe header padding bit is not zero",
        ));
    }
    let kind = reader.read_bits(6)?;
    let wasted = if reader.read_bits(1)? == 1 {
        reader.read_unary()? + 1
    } else {
        0
    };
    let effective = bits.checked_sub(wasted).ok_or(FlacError::Format(
        "a subframe uses more wasted bits than its bit depth",
    ))?;
    if effective == 0 || effective > 33 {
        return Err(FlacError::Format("the subframe bit depth is invalid"));
    }
    match kind {
        0 => {
            let value = reader.read_signed64(effective)?;
            samples.fill(value);
        }
        1 => {
            for sample in samples.iter_mut() {
                *sample = reader.read_signed64(effective)?;
            }
        }
        8..=12 => {
            let order = usize::try_from(kind - 8).unwrap();
            decode_fixed(reader, block, effective, order, samples, residual)?;
        }
        32..=63 => {
            let order = usize::try_from(kind - 31).unwrap();
            decode_lpc(reader, block, effective, order, samples, residual)?;
        }
        _ => return Err(FlacError::Format("the subframe type is reserved")),
    }
    let limit = 1i64 << (effective - 1);
    if samples
        .iter()
        .any(|value| *value < -limit || *value > limit - 1)
    {
        return Err(FlacError::Format(
            "a subframe sample is outside its declared bit depth",
        ));
    }
    if wasted > 0 {
        for sample in samples.iter_mut() {
            *sample <<= wasted;
        }
    }
    Ok(())
}

fn decode_fixed(
    reader: &mut BitReader<'_>,
    block: usize,
    bits: u32,
    order: usize,
    samples: &mut [i64],
    residual: &mut [i32],
) -> Result<(), FlacError> {
    if order > block {
        return Err(FlacError::Format(
            "the fixed predictor order exceeds the block size",
        ));
    }
    for sample in &mut samples[..order] {
        *sample = reader.read_signed64(bits)?;
    }
    read_residual(reader, block, order, residual)?;
    for index in order..block {
        let prediction = match order {
            0 => 0,
            1 => samples[index - 1],
            2 => 2 * samples[index - 1] - samples[index - 2],
            3 => 3 * samples[index - 1] - 3 * samples[index - 2] + samples[index - 3],
            4 => {
                4 * samples[index - 1] - 6 * samples[index - 2] + 4 * samples[index - 3]
                    - samples[index - 4]
            }
            _ => unreachable!("fixed predictor orders stop at four"),
        };
        samples[index] = prediction + i64::from(residual[index - order]);
    }
    Ok(())
}

fn decode_lpc(
    reader: &mut BitReader<'_>,
    block: usize,
    bits: u32,
    order: usize,
    samples: &mut [i64],
    residual: &mut [i32],
) -> Result<(), FlacError> {
    if order > block {
        return Err(FlacError::Format(
            "the linear predictor order exceeds the block size",
        ));
    }
    for sample in &mut samples[..order] {
        *sample = reader.read_signed64(bits)?;
    }
    let precision_code = reader.read_bits(4)?;
    if precision_code == 0b1111 {
        return Err(FlacError::Format(
            "the linear predictor coefficient precision is forbidden",
        ));
    }
    let precision = precision_code + 1;
    let shift = reader.read_signed(5)?;
    if shift < 0 {
        return Err(FlacError::Format("the linear predictor shift is negative"));
    }
    let mut coefficients = [0i32; 32];
    for coefficient in &mut coefficients[..order] {
        *coefficient = reader.read_signed(precision)?;
    }
    read_residual(reader, block, order, residual)?;
    for index in order..block {
        let mut sum = 0i64;
        for tap in 0..order {
            sum += i64::from(coefficients[tap]) * samples[index - 1 - tap];
        }
        samples[index] = (sum >> shift) + i64::from(residual[index - order]);
    }
    Ok(())
}

fn read_residual(
    reader: &mut BitReader<'_>,
    block: usize,
    order: usize,
    residual: &mut [i32],
) -> Result<(), FlacError> {
    let method = reader.read_bits(2)?;
    let parameter_bits = match method {
        0 => 4,
        1 => 5,
        _ => {
            return Err(FlacError::Format("the residual coding method is reserved"));
        }
    };
    let partition_order = reader.read_bits(4)?;
    let partitions = 1usize << partition_order;
    if !block.is_multiple_of(partitions) {
        return Err(FlacError::Format(
            "the residual partition order does not divide the block size",
        ));
    }
    let per_partition = block >> partition_order;
    if per_partition <= order {
        return Err(FlacError::Format(
            "a residual partition is too small for the predictor order",
        ));
    }
    let escape = (1u32 << parameter_bits) - 1;
    let mut index = 0;
    for partition in 0..partitions {
        let count = if partition == 0 {
            per_partition - order
        } else {
            per_partition
        };
        let parameter = reader.read_bits(parameter_bits)?;
        if parameter == escape {
            let width = reader.read_bits(5)?;
            for _ in 0..count {
                residual[index] = if width == 0 {
                    0
                } else {
                    reader.read_signed(width)?
                };
                index += 1;
            }
        } else {
            for _ in 0..count {
                let quotient = reader.read_unary()?;
                let remainder = if parameter == 0 {
                    0
                } else {
                    reader.read_bits(parameter)?
                };
                let folded = (u64::from(quotient) << parameter) | u64::from(remainder);
                let value = if folded & 1 == 1 {
                    -((folded >> 1) as i64) - 1
                } else {
                    (folded >> 1) as i64
                };
                if value >= 1 << 31 || value <= -(1 << 31) {
                    return Err(FlacError::Format(
                        "the residual sample is outside the 32-bit range",
                    ));
                }
                residual[index] = value as i32;
                index += 1;
            }
        }
    }
    Ok(())
}
