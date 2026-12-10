// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded decoding of XMA2 and WMA Pro frames.
//!
//! XMA2 uses a fixed 512-sample frame and 128-, 256- and 512-sample
//! transform blocks. The generic WMA Pro interface takes explicit container
//! configuration. The bitstream interpretation is based
//! on the public format reading in FFmpeg at revision
//! b08d7969c550a804a59511c7b83f2dd8cc0499b8 (`libavcodec/wmaprodec.c`).
//! The implementation is original Rust; numeric entropy tables are attributed
//! separately in their module.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod parser;
mod tables;
mod transform;

use crate::xma::{XMA_FRAME_LENGTH_BITS, XmaFrame};
use parser::StreamParser;
use std::fmt;
use transform::Overlap;

/// Number of samples per channel in one XMA2 frame.
pub const FRAME_SAMPLES: usize = 512;

/// Failure to decode a bounded XMA2 or WMA Pro bitstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmaDecodeError {
    /// Unsupported codec configuration.
    InvalidConfiguration(&'static str),
    /// Inconsistent frame structure or sample values.
    InvalidFrame(&'static str),
    /// Malformed variable-length code or coefficient index.
    InvalidCode(&'static str),
    /// The field extends beyond the declared frame length.
    Truncated,
    /// A format feature whose behavior has insufficient public evidence.
    Unsupported(&'static str),
}

impl fmt::Display for XmaDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration(reason) => {
                write!(f, "invalid audio codec configuration: {reason}")
            }
            Self::InvalidFrame(reason) => write!(f, "invalid audio codec frame: {reason}"),
            Self::InvalidCode(reason) => write!(f, "invalid audio codec code: {reason}"),
            Self::Truncated => f.write_str("truncated audio codec frame"),
            Self::Unsupported(reason) => write!(f, "unsupported audio codec feature: {reason}"),
        }
    }
}

impl std::error::Error for XmaDecodeError {}

struct BitReader<'a> {
    bytes: &'a [u8],
    cursor: usize,
    end: usize,
}

impl<'a> BitReader<'a> {
    fn new(frame: &'a XmaFrame) -> Result<Self, XmaDecodeError> {
        Self::from_extent(
            &frame.bytes,
            usize::from(frame.bit_len),
            Some(XMA_FRAME_LENGTH_BITS),
        )
    }

    fn from_extent(
        bytes: &'a [u8],
        end: usize,
        prefix: Option<usize>,
    ) -> Result<Self, XmaDecodeError> {
        // The public WMA Pro reading bounds compressed frame storage to
        // 32 KiB. XMA2 has the narrower 15-bit logical length prefix.
        let limit = prefix.map_or(32 * 1024 * 8, |bits| ((1 << bits) - 1).min(32 * 1024 * 8));
        if end < prefix.unwrap_or(1) || end > limit || bytes.len() != end.div_ceil(8) {
            return Err(XmaDecodeError::InvalidFrame("invalid frame extent"));
        }
        let mut reader = Self {
            bytes,
            cursor: 0,
            end,
        };
        if let Some(bits) = prefix
            && reader.read(bits)? as usize != end
        {
            return Err(XmaDecodeError::InvalidFrame(
                "frame length prefix disagrees with extent",
            ));
        }
        Ok(reader)
    }

    fn remaining(&self) -> usize {
        self.end - self.cursor
    }

    fn read(&mut self, count: usize) -> Result<u32, XmaDecodeError> {
        if count > 32 || count > self.remaining() {
            return Err(XmaDecodeError::Truncated);
        }
        let mut value = 0;
        for bit in self.cursor..self.cursor + count {
            value = (value << 1) | u32::from((self.bytes[bit / 8] >> (7 - bit % 8)) & 1);
        }
        self.cursor += count;
        Ok(value)
    }

    fn flag(&mut self) -> Result<bool, XmaDecodeError> {
        Ok(self.read(1)? != 0)
    }

    fn signed(&mut self, count: usize) -> Result<i32, XmaDecodeError> {
        if !(1..=32).contains(&count) {
            return Err(XmaDecodeError::InvalidCode("invalid signed field width"));
        }
        let value = self.read(count)?;
        let shift = 32 - count;
        Ok(((value << shift) as i32) >> shift)
    }

    fn skip(&mut self, count: usize) -> Result<(), XmaDecodeError> {
        if count > self.remaining() {
            return Err(XmaDecodeError::Truncated);
        }
        self.cursor += count;
        Ok(())
    }
}

#[derive(Clone)]
struct Profile {
    channels: usize,
    sample_rate: u32,
    frame: usize,
    partition_shift: usize,
    prefix: Option<usize>,
    drc: bool,
    pcm_bits: u8,
    lfe: Option<usize>,
    xma: bool,
}

impl Profile {
    fn xma(channels: usize, sample_rate: u32) -> Result<Self, XmaDecodeError> {
        if !(1..=2).contains(&channels) || sample_rate == 0 {
            return Err(XmaDecodeError::InvalidConfiguration(
                "invalid XMA2 stream configuration",
            ));
        }
        Ok(Self {
            channels,
            sample_rate,
            frame: FRAME_SAMPLES,
            partition_shift: 2,
            prefix: Some(XMA_FRAME_LENGTH_BITS),
            drc: true,
            pcm_bits: 16,
            lfe: None,
            xma: true,
        })
    }

    fn wma(
        channels: usize,
        sample_rate: u32,
        channel_mask: u32,
        pcm_bits: u8,
        flags: u16,
        block_align: usize,
    ) -> Result<Self, XmaDecodeError> {
        if !(1..=8).contains(&channels)
            || !(1..=192000).contains(&sample_rate)
            || !(1..=32).contains(&pcm_bits)
            || block_align == 0
            || (channel_mask != 0 && channel_mask.count_ones() as usize != channels)
        {
            return Err(XmaDecodeError::InvalidConfiguration(
                "invalid WMA Pro stream configuration",
            ));
        }
        if flags & !0xfe != 0 {
            return Err(XmaDecodeError::Unsupported(
                "unknown WMA Pro compression flags",
            ));
        }
        // Frame duration is selected by sample-rate class and bits 1-2 of
        // the WMA Pro compression flags (public FFmpeg wma_common.c).
        let base = match sample_rate {
            0..=16000 => 9,
            16001..=22050 => 10,
            22051..=48000 => 11,
            48001..=96000 => 12,
            _ => 13,
        };
        let frame_bits = base + [0, 1, -1, -2][usize::from((flags >> 1) & 3)];
        let partition_shift = usize::from((flags >> 3) & 7);
        if frame_bits > 13 || partition_shift > 5 || frame_bits < (6 + partition_shift) as i32 {
            return Err(XmaDecodeError::InvalidConfiguration(
                "invalid WMA Pro partition limits",
            ));
        }
        let prefix_width = block_align.ilog2() as usize + 4;
        if prefix_width > 25 {
            return Err(XmaDecodeError::InvalidConfiguration(
                "WMA Pro frame prefix exceeds 25 bits",
            ));
        }
        let lfe = (channel_mask & 8 != 0).then(|| (channel_mask & 7).count_ones() as usize);
        Ok(Self {
            channels,
            sample_rate,
            frame: 1 << frame_bits,
            partition_shift,
            prefix: (flags & 0x40 != 0).then_some(prefix_width),
            drc: flags & 0x80 != 0,
            pcm_bits,
            lfe,
            xma: false,
        })
    }
}

/// Stateful WMA Pro frame decoder with caller-provided container configuration.
///
/// Packet framing and container extraction are handled by the caller. The
/// initial output contains codec priming. As with XMA2, failed frames are atomic.
#[derive(Clone)]
pub struct WmaProDecoder {
    decoder: XmaDecoder,
    profile: Profile,
}

impl WmaProDecoder {
    /// Initialize from WMA Pro channel count, sample rate, channel mask,
    /// original PCM depth, compression flags and packet block alignment.
    ///
    /// Bits outside the public frame length, partition, prefix and DRC
    /// fields are refused because their effects are unknown.
    pub fn new(
        channels: usize,
        sample_rate: u32,
        channel_mask: u32,
        bits_per_sample: u8,
        decode_flags: u16,
        block_align: usize,
    ) -> Result<Self, XmaDecodeError> {
        let profile = Profile::wma(
            channels,
            sample_rate,
            channel_mask,
            bits_per_sample,
            decode_flags,
            block_align,
        )?;
        Ok(Self {
            decoder: XmaDecoder::from_profile(profile.clone()),
            profile,
        })
    }

    /// Number of samples per channel emitted by each frame.
    pub fn frame_samples(&self) -> usize {
        self.profile.frame
    }

    /// Decode one complete frame with its exact logical bit length.
    pub fn decode_frame(
        &mut self,
        bytes: &[u8],
        bit_len: usize,
    ) -> Result<Vec<f32>, XmaDecodeError> {
        let reader = BitReader::from_extent(bytes, bit_len, self.profile.prefix)?;
        self.decoder.decode(reader)
    }

    /// Raw frame trim metadata from the last successful decode.
    pub fn last_trim(&self) -> (usize, usize) {
        self.decoder.last_trim()
    }

    /// Emit retained overlap once per stream.
    pub fn finish(&mut self) -> Result<Vec<f32>, XmaDecodeError> {
        self.decoder.finish()
    }
}

/// Stateful inverse transform for one mono or stereo XMA2 stream.
///
/// Each call outputs the next 512 interleaved samples per channel, including
/// the initial overlap history. The first output block is codec priming and
/// the final retained history is available through [`Self::finish`]. A failed
/// frame leaves parser and overlap state unchanged.
#[derive(Clone)]
pub struct XmaDecoder {
    parser: StreamParser,
    overlap: Vec<Overlap>,
    trim: (usize, usize),
    finished: bool,
    frame: usize,
}

impl XmaDecoder {
    /// Initialize an XMA2 stream with a known channel count and sample rate.
    pub fn new(channels: usize, sample_rate: u32) -> Result<Self, XmaDecodeError> {
        Ok(Self::from_profile(Profile::xma(channels, sample_rate)?))
    }

    fn from_profile(profile: Profile) -> Self {
        let overlap = vec![Overlap::new(profile.frame, profile.pcm_bits); profile.channels];
        let frame = profile.frame;
        Self {
            parser: StreamParser::new(profile),
            overlap,
            trim: (0, 0),
            finished: false,
            frame,
        }
    }

    /// Decode the bitstream and emit one interleaved overlap-add block.
    pub fn decode_frame(&mut self, frame: &XmaFrame) -> Result<Vec<f32>, XmaDecodeError> {
        self.decode(BitReader::new(frame)?)
    }

    fn decode(&mut self, mut reader: BitReader<'_>) -> Result<Vec<f32>, XmaDecodeError> {
        if self.finished {
            return Err(XmaDecodeError::InvalidFrame("stream was already finished"));
        }
        let mut parser = self.parser.clone();
        let spectral = parser.parse_frame(&mut reader)?;
        if reader.remaining() != 0 || spectral.channels.len() != self.overlap.len() {
            return Err(XmaDecodeError::InvalidFrame("incomplete frame decoding"));
        }
        let mut overlap = self.overlap.clone();
        let channels = overlap.len();
        let mut output = vec![0.; self.frame * channels];
        for (index, (state, blocks)) in overlap.iter_mut().zip(&spectral.channels).enumerate() {
            let decoded = state.synthesize(blocks)?;
            for (frame, sample) in output.chunks_exact_mut(channels).zip(decoded) {
                frame[index] = sample;
            }
        }
        self.parser = parser;
        self.overlap = overlap;
        self.trim = (spectral.trim_start, spectral.trim_end);
        Ok(output)
    }

    /// Per-frame bitstream trim metadata from the last successful decode.
    ///
    /// This is raw metadata. Container-level play and loop coordinates must be
    /// applied by the caller, after aligning all streams.
    pub fn last_trim(&self) -> (usize, usize) {
        self.trim
    }

    /// Emit the final retained overlap followed by zeros, once per stream.
    pub fn finish(&mut self) -> Result<Vec<f32>, XmaDecodeError> {
        if self.finished {
            return Err(XmaDecodeError::InvalidFrame("stream was already finished"));
        }
        self.finished = true;
        let channels = self.overlap.len();
        let mut output = vec![0.; self.frame * channels];
        for (index, state) in self.overlap.iter().enumerate() {
            for (frame, sample) in output.chunks_exact_mut(channels).zip(state.tail()) {
                frame[index] = *sample;
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(bits: &str) -> (Vec<u8>, usize) {
        let mut data = vec![0; bits.len().div_ceil(8)];
        for (i, bit) in bits.bytes().enumerate() {
            if bit == b'1' {
                data[i / 8] |= 1 << (7 - i % 8);
            }
        }
        (data, bits.len())
    }

    #[test]
    fn wma_profiles_decode_silent_frame_without_xma_header() {
        // 48 kHz, no DRC, fixed 2048 block, three channels.
        // No postprocessing/trim/fill/reserved/transform header; group
        // contains only channel 0, remaining pair uses no transform.
        // All three channels have zero coefficients. Unprefixed trailer 10.
        let (bytes, bit_len) = packed("000001001000010");
        let mut decoder = WmaProDecoder::new(3, 48_000, 7, 24, 0, 2048).unwrap();
        assert_eq!(decoder.frame_samples(), 2048);
        assert_eq!(
            decoder.decode_frame(&bytes, bit_len).unwrap(),
            vec![0.; 6144]
        );
        assert_eq!(decoder.finish().unwrap(), vec![0.; 6144]);
        assert!(decoder.decode_frame(&bytes, bit_len).is_err());
    }

    #[test]
    fn thirty_two_sixty_four_sample_subframes_cover_one_frame() {
        // 48 kHz WMA Pro, max 32 subframes, common layout, 31 explicit
        // shift=5 lengths and one implicit final length. See wma_common.c
        // and the public tile syntax description in wmaprodec.c.
        let body = format!("1{}0{}10", "101".repeat(31), "000".repeat(32));
        let (bytes, bit_len) = packed(&body);
        let mut decoder = WmaProDecoder::new(1, 48_000, 0, 16, 5 << 3, 2048).unwrap();
        assert_eq!(decoder.frame_samples(), 2048);
        assert_eq!(
            decoder.decode_frame(&bytes, bit_len).unwrap(),
            vec![0.; 2048]
        );
    }

    #[test]
    fn profile_flags_select_frame_and_partition_limits() {
        for (rate, flags, size) in [
            (16_000, 6, 128),
            (16_000, 4, 256),
            (16_000, 0, 512),
            (22_050, 0, 1024),
            (48_000, 0, 2048),
            (48_000, 2, 4096),
            (96_000, 2, 8192),
        ] {
            assert_eq!(
                WmaProDecoder::new(1, rate, 0, 16, flags, 2048)
                    .unwrap()
                    .frame_samples(),
                size
            );
        }
        assert!(WmaProDecoder::new(1, 16_000, 0, 16, 5 << 3, 2048).is_err());
        assert!(WmaProDecoder::new(1, 48_000, 0, 16, (5 << 3) | 2, 2048).is_ok());
        assert!(WmaProDecoder::new(1, 48_000, 0, 16, 5 << 3, 2048).is_ok());
        assert!(WmaProDecoder::new(1, 16_000, 0, 16, 0x14, 2048).is_ok());
        assert!(WmaProDecoder::new(1, 48_000, 0, 16, 6 << 3, 2048).is_err());
    }
}
