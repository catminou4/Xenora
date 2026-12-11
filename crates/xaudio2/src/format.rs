// SPDX-License-Identifier: GPL-3.0-or-later

//! Wave format validation and bounded decoding of a single audio block.

use crate::consts::{XAUDIO2_MAX_AUDIO_CHANNELS, XAUDIO2_MAX_SAMPLE_RATE, XAUDIO2_MIN_SAMPLE_RATE};
use crate::hresult::Error;

const PCM_TAG: u16 = 1;
const ADPCM_TAG: u16 = 2;
const IMA_ADPCM_TAG: u16 = 0x11;
const FLOAT_TAG: u16 = 3;
const XMA_TAG: u16 = 0x165;
const XMA2_TAG: u16 = 0x166;
const EXTENSIBLE_TAG: u16 = 0xfffe;
// Canonical audio subtype GUID base, following the little-endian Data1 tag.
const SUBTYPE_GUID_TAIL: [u8; 12] = [0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];

// Microsoft Multimedia Data Standards Update, April 15, 1994, pp. 22–25.
const COEFFICIENTS: [(i16, i16); 7] = [
    (256, 0),
    (512, -256),
    (0, 0),
    (192, 64),
    (240, 0),
    (460, -208),
    (392, -232),
];
const ADAPTATION: [i128; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
];

/// The sample encoding of a wave format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// Linear PCM with 16 bits per sample.
    Pcm16,
    /// Packed signed linear PCM with 24 bits per sample.
    Pcm24,
    /// IEEE float with 32 bits per sample.
    Float32,
    /// Microsoft ADPCM, using the seven standard predictor coefficients.
    MsAdpcm {
        /// Decoded frames in each compressed block.
        samples_per_block: u16,
    },
    /// XMA2 packetized compressed audio.
    Xma2(Xma2Format),
    /// IMA/DVI ADPCM, using the standard 89-step quantization table.
    ImaAdpcm {
        /// Decoded frames in each compressed block.
        samples_per_block: u16,
    },
}

/// XMA2WAVEFORMATEX metadata describing one complete data extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xma2Format {
    /// Number of independently coded mono or stereo streams.
    pub streams: u16,
    /// Speaker position mask.
    pub channel_mask: u32,
    /// Total encoded sample frames per channel.
    pub samples_encoded: u32,
    /// Maximum bytes per encoded block.
    pub bytes_per_block: u32,
    /// First sample frame of the default play region.
    pub play_begin: u32,
    /// Length of the default play region.
    pub play_length: u32,
    /// First sample frame of the default loop region.
    pub loop_begin: u32,
    /// Length of the default loop region.
    pub loop_length: u32,
    /// Default repeat count (255 repeats indefinitely).
    pub loop_count: u8,
    /// XMA encoder version.
    pub encoder_version: u8,
    /// Number of blocks in the declared data extent.
    pub block_count: u16,
}

impl Xma2Format {
    fn validate(self, channels: u16, rate: u32) -> Result<(), Error> {
        let maximum_bytes = u64::from(self.bytes_per_block) * u64::from(self.block_count);
        if self.streams == 0
            || usize::from(self.streams) > crate::xma::XMA_MAX_STREAMS
            || self.streams > channels
            || self.streams.saturating_mul(2) < channels
            || (self.channel_mask != 0 && self.channel_mask.count_ones() != u32::from(channels))
            || self.samples_encoded == 0
            || self.bytes_per_block == 0
            || !self
                .bytes_per_block
                .is_multiple_of(crate::xma::XMA_PACKET_BYTES as u32)
            || self.block_count == 0
            || maximum_bytes > u64::from(u32::MAX)
            || self
                .play_begin
                .checked_add(self.play_length)
                .is_none_or(|end| end > self.samples_encoded)
            || self
                .loop_begin
                .checked_add(self.loop_length)
                .is_none_or(|end| end > self.samples_encoded)
            || (self.play_length == 0 && self.play_begin != 0)
            || (self.loop_count != 0
                && (self.loop_length == 0
                    || self.loop_begin + self.loop_length <= self.play_begin
                    || (self.play_length != 0
                        && self.loop_begin + self.loop_length
                            > self.play_begin + self.play_length)))
        {
            return Err(Error::InvalidArg(
                "the XMA2 header has an invalid or unbounded extent",
            ));
        }
        // A packet declares at most 63 frame starts. Reject an impossible
        // nominal sample extent at voice creation as well as submission.
        let maximum_samples = maximum_bytes / crate::xma::XMA_PACKET_BYTES as u64 * 63 * 512
            / u64::from(self.streams);
        if u64::from(self.samples_encoded) > maximum_samples {
            return Err(Error::InvalidArg(
                "XMA2 sample count exceeds the declared packet extent",
            ));
        }
        if maximum_bytes > crate::xma::XMA_MAX_INPUT_BYTES as u64
            || self.streams != channels.div_ceil(2)
            || !matches!(channels, 1 | 2 | 4 | 6)
            || !matches!(rate, 24_000 | 32_000 | 44_100 | 48_000)
            || !matches!(self.encoder_version, 4)
            || (self.channel_mask != 0
                && !matches!(
                    (channels, self.channel_mask),
                    (1, 0x4) | (2, 0x3) | (4, 0x33) | (6, 0x3f | 0x60f)
                ))
        {
            return Err(Error::NotImplemented(
                "the XMA2 stream configuration is not modelled",
            ));
        }
        Ok(())
    }

    fn frame_count(self, bytes: u32) -> Result<u32, Error> {
        if bytes == 0
            || !bytes.is_multiple_of(crate::xma::XMA_PACKET_BYTES as u32)
            || bytes.div_ceil(self.bytes_per_block) != u32::from(self.block_count)
            || bytes / (crate::xma::XMA_PACKET_BYTES as u32) < u32::from(self.streams)
        {
            return Err(Error::InvalidArg(
                "XMA2 needs a complete packet-aligned data extent",
            ));
        }
        let maximum_samples = u64::from(bytes / crate::xma::XMA_PACKET_BYTES as u32) * 63 * 512
            / u64::from(self.streams);
        if u64::from(self.samples_encoded) > maximum_samples {
            return Err(Error::InvalidArg(
                "XMA2 sample count exceeds the packet frame-count domain",
            ));
        }
        Ok(self.samples_encoded)
    }
}

/// The wave format of a source voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveFormat {
    /// The sample encoding.
    pub format: SampleFormat,
    /// The number of channels.
    pub channels: u16,
    /// The sample rate in hertz.
    pub sample_rate: u32,
    /// The size of one encoded block in bytes (one frame for PCM/float).
    pub block_align: u16,
}

impl WaveFormat {
    /// The number of bytes a WAVEFORMATEX structure occupies on the wire.
    pub const STRUCTURE_SIZE: usize = 18;

    /// Maximum supported header read, including the bounded XMA2 header.
    pub const MAX_STRUCTURE_SIZE: usize = 52;

    /// Minimum readable header for the given format tag. PCM can use the
    /// 16-byte PCMWAVEFORMAT structure, which has no `cbSize` field.
    pub const fn header_size(format_tag: u16) -> usize {
        match format_tag {
            PCM_TAG => 16,
            _ => Self::STRUCTURE_SIZE,
        }
    }

    /// Determine the full header size from a base header, refusing malformed
    /// extension sizes before the caller reads any extension from guest memory.
    /// Unsupported tags other than XMA2 require only the base header.
    pub fn required_size(header: &[u8]) -> Result<usize, Error> {
        let Some(tag) = header.first_chunk::<2>() else {
            return Err(Error::InvalidArg("a wave format needs a format tag"));
        };
        let tag = u16::from_le_bytes(*tag);
        let base = Self::header_size(tag);
        if header.len() < base {
            return Err(Error::InvalidArg("the wave format header is incomplete"));
        }
        let extra = match tag {
            ADPCM_TAG => 32,
            IMA_ADPCM_TAG => 2,
            XMA2_TAG => 34,
            EXTENSIBLE_TAG => 22,
            FLOAT_TAG => 0,
            _ => return Ok(base),
        };
        if usize::from(read_u16(header, 16)) != extra {
            return Err(Error::InvalidArg(
                "the wave format extension size is invalid",
            ));
        }
        Ok(base + extra)
    }

    /// Reads a PCMWAVEFORMAT or WAVEFORMATEX header, including any supported
    /// format extension. Malformed headers are invalid arguments, while
    /// well-formed unsupported encodings are explicitly refused.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let required = Self::required_size(bytes)?;
        if bytes.len() < required {
            return Err(Error::InvalidArg("the wave format extension is incomplete"));
        }
        let mut tag = read_u16(bytes, 0);
        if tag == XMA_TAG {
            return Err(Error::NotImplemented("XMA1 decoding is not implemented"));
        }
        if !matches!(
            tag,
            PCM_TAG | FLOAT_TAG | ADPCM_TAG | IMA_ADPCM_TAG | XMA2_TAG | EXTENSIBLE_TAG
        ) {
            return Err(Error::NotImplemented("the wave format tag is not modelled"));
        }
        let channels = read_u16(bytes, 2);
        let sample_rate = read_u32(bytes, 4);
        let average_bytes = read_u32(bytes, 8);
        let block_align = read_u16(bytes, 12);
        let bits = read_u16(bytes, 14);
        validate_common(channels, sample_rate)?;

        if tag == XMA2_TAG {
            return parse_xma2(bytes, channels, sample_rate, block_align, bits);
        }
        if tag == EXTENSIBLE_TAG {
            tag = extensible_subtype(bytes, channels, bits)?;
        }

        let format = if tag == ADPCM_TAG {
            if bits != 4 {
                return Err(Error::InvalidArg(
                    "Microsoft ADPCM must use four bits per sample",
                ));
            }
            if usize::from(read_u16(bytes, 20)) != COEFFICIENTS.len() {
                return Err(Error::InvalidArg(
                    "Microsoft ADPCM needs seven coefficient pairs",
                ));
            }
            for (index, &(first, second)) in COEFFICIENTS.iter().enumerate() {
                if (
                    read_i16(bytes, 22 + index * 4),
                    read_i16(bytes, 24 + index * 4),
                ) != (first, second)
                {
                    return Err(Error::InvalidArg(
                        "the Microsoft ADPCM coefficients are invalid",
                    ));
                }
            }
            SampleFormat::MsAdpcm {
                samples_per_block: read_u16(bytes, 18),
            }
        } else if tag == IMA_ADPCM_TAG {
            if bits != 4 {
                return Err(Error::InvalidArg("IMA ADPCM must use four bits per sample"));
            }
            SampleFormat::ImaAdpcm {
                samples_per_block: read_u16(bytes, 18),
            }
        } else {
            if tag == PCM_TAG && (bits == 0 || !bits.is_multiple_of(8)) {
                return Err(Error::InvalidArg(
                    "a PCM bit depth must be a nonzero multiple of 8",
                ));
            }
            if tag == FLOAT_TAG && bits != 32 {
                return Err(Error::InvalidArg(
                    "an IEEE float wave format must be 32 bits",
                ));
            }
            let expected_align = u32::from(channels) * u32::from(bits) / 8;
            if u32::from(block_align) != expected_align {
                return Err(Error::InvalidArg(
                    "the block alignment does not match the format",
                ));
            }
            if sample_rate.checked_mul(expected_align) != Some(average_bytes) {
                return Err(Error::InvalidArg(
                    "the average byte rate does not match the format",
                ));
            }
            match (tag, bits) {
                (PCM_TAG, 16) => SampleFormat::Pcm16,
                (PCM_TAG, 24) => SampleFormat::Pcm24,
                (FLOAT_TAG, 32) => SampleFormat::Float32,
                _ => return Err(Error::NotImplemented("the PCM bit depth is not modelled")),
            }
        };
        let wave = Self {
            format,
            channels,
            sample_rate,
            block_align,
        };
        wave.validate()?;
        if matches!(
            format,
            SampleFormat::MsAdpcm { .. } | SampleFormat::ImaAdpcm { .. }
        ) {
            let expected = sample_rate * u32::from(block_align) / wave.frames_per_block();
            if average_bytes != expected {
                return Err(Error::InvalidArg(
                    "the ADPCM average byte rate does not match the format",
                ));
            }
        }
        Ok(wave)
    }

    /// Verify the encoding, channel count, block size and sample rate, including
    /// directly constructed and reconfigured formats.
    pub fn validate(&self) -> Result<(), Error> {
        validate_common(self.channels, self.sample_rate)?;
        let channels = u32::from(self.channels);
        let expected = match self.format {
            SampleFormat::Pcm16 => channels * 2,
            SampleFormat::Xma2(metadata) => {
                metadata.validate(self.channels, self.sample_rate)?;
                channels * 2
            }
            SampleFormat::Pcm24 => channels * 3,
            SampleFormat::Float32 => channels * 4,
            SampleFormat::MsAdpcm { samples_per_block } => {
                if !(32..=512).contains(&samples_per_block) {
                    return Err(Error::InvalidArg(
                        "ADPCM block frame count must be between 32 and 512",
                    ));
                }
                // There are seven header bytes per channel and four bits per
                // channel for each remaining frame. The bounded subset requires
                // no trailing padding nibbles.
                let nibbles = channels * u32::from(samples_per_block - 2);
                if !nibbles.is_multiple_of(2) {
                    return Err(Error::InvalidArg(
                        "ADPCM blocks must contain whole encoded bytes",
                    ));
                }
                7 * channels + nibbles / 2
            }
            SampleFormat::ImaAdpcm { samples_per_block } => {
                // Microsoft Multimedia Data Standards Update: each block holds
                // a four-byte header per channel, then interleaved whole
                // 32-bit words of eight nibbles per channel. The final word of
                // a channel can carry unused padding nibbles.
                if !(2..=8192).contains(&samples_per_block) {
                    return Err(Error::InvalidArg(
                        "IMA ADPCM block frame count must be between 2 and 8192",
                    ));
                }
                let words = u32::from(samples_per_block - 1).div_ceil(8);
                4 * channels + 4 * channels * words
            }
        };
        if u32::from(self.block_align) != expected {
            return Err(Error::InvalidArg(
                "the block alignment does not match the format",
            ));
        }
        let supported = match self.format {
            SampleFormat::MsAdpcm { .. } | SampleFormat::ImaAdpcm { .. } => {
                matches!(self.channels, 1 | 2)
            }
            SampleFormat::Xma2(_) => matches!(self.channels, 1 | 2 | 4 | 6),
            _ => matches!(self.channels, 1 | 2 | 6),
        };
        if !supported {
            return Err(Error::NotImplemented(
                "the channel count is not modelled for this encoding",
            ));
        }
        Ok(())
    }

    /// Decoded frames represented by one encoded block.
    pub const fn frames_per_block(&self) -> u32 {
        match self.format {
            SampleFormat::MsAdpcm { samples_per_block }
            | SampleFormat::ImaAdpcm { samples_per_block } => samples_per_block as u32,
            _ => 1,
        }
    }

    /// Count decoded frames, including the silence-padded terminal ADPCM block.
    /// Linear encodings must contain complete frames.
    pub fn frame_count(&self, audio_bytes: u32) -> Result<u32, Error> {
        self.validate()?;
        if let SampleFormat::Xma2(metadata) = self.format {
            return metadata.frame_count(audio_bytes);
        }
        let align = u32::from(self.block_align);
        let tail = audio_bytes % align;
        let adpcm_header = match self.format {
            SampleFormat::MsAdpcm { .. } => Some(7 * u32::from(self.channels)),
            SampleFormat::ImaAdpcm { .. } => Some(4 * u32::from(self.channels)),
            _ => None,
        };
        if tail != 0 && adpcm_header.is_none_or(|header| tail < header) {
            return Err(Error::InvalidArg("the final audio block is incomplete"));
        }
        audio_bytes
            .div_ceil(align)
            .checked_mul(self.frames_per_block())
            .ok_or(Error::InvalidArg("the decoded frame count overflows"))
    }

    /// Decode one encoded block to interleaved f32 samples. A short terminal
    /// ADPCM block with a complete header is padded with decoded silence.
    /// Integer samples use a power-of-two full-scale divisor. Float samples
    /// must be finite. Only the input block is read, with no external state.
    pub fn decode_block(&self, bytes: &[u8]) -> Result<Vec<f32>, Error> {
        self.validate()?;
        if matches!(self.format, SampleFormat::Xma2(_)) {
            return Err(Error::InvalidCall(
                "XMA2 requires a stateful packet decoder",
            ));
        }
        let max_size = usize::from(self.block_align);
        let min_size = match self.format {
            SampleFormat::MsAdpcm { .. } => 7 * usize::from(self.channels),
            SampleFormat::ImaAdpcm { .. } => 4 * usize::from(self.channels),
            _ => max_size,
        };
        if !(min_size..=max_size).contains(&bytes.len()) {
            return Err(Error::InvalidArg(
                "the encoded audio block has the wrong size",
            ));
        }
        match self.format {
            SampleFormat::MsAdpcm { samples_per_block } => decode_adpcm(
                bytes,
                usize::from(self.channels),
                usize::from(samples_per_block),
            ),
            SampleFormat::ImaAdpcm { samples_per_block } => decode_ima_adpcm(
                bytes,
                usize::from(self.channels),
                usize::from(samples_per_block),
            ),
            _ => self.decode_linear(bytes),
        }
    }

    /// Decode a bounded contiguous span of uncompressed frames without allocating per frame.
    pub(crate) fn decode_linear(&self, bytes: &[u8]) -> Result<Vec<f32>, Error> {
        self.validate()?;
        if !bytes.len().is_multiple_of(usize::from(self.block_align)) {
            return Err(Error::InvalidArg(
                "the linear audio span has an incomplete frame",
            ));
        }
        match self.format {
            SampleFormat::Pcm16 => Ok(bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
                .collect()),
            SampleFormat::Pcm24 => Ok(bytes
                .as_chunks::<3>()
                .0
                .iter()
                .map(|b| {
                    let signed = i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
                    signed as f32 / 8_388_608.0
                })
                .collect()),
            SampleFormat::Float32 => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| {
                    let sample = f32::from_le_bytes(*b);
                    if sample.is_finite() {
                        Ok(sample)
                    } else {
                        Err(Error::InvalidArg("the float sample is not finite"))
                    }
                })
                .collect(),
            SampleFormat::MsAdpcm { .. }
            | SampleFormat::ImaAdpcm { .. }
            | SampleFormat::Xma2(_) => Err(Error::InvalidArg(
                "linear audio decoding requires PCM or IEEE float",
            )),
        }
    }
}

fn extensible_subtype(bytes: &[u8], channels: u16, container_bits: u16) -> Result<u16, Error> {
    if bytes[28..40] != SUBTYPE_GUID_TAIL {
        return Err(Error::NotImplemented(
            "the extensible format subtype is not modelled",
        ));
    }
    let tag = match read_u32(bytes, 24) {
        1 => PCM_TAG,
        3 => FLOAT_TAG,
        _ => {
            return Err(Error::NotImplemented(
                "the extensible format subtype is not modelled",
            ));
        }
    };
    let valid_bits = read_u16(bytes, 18);
    if container_bits == 0
        || !container_bits.is_multiple_of(8)
        || valid_bits == 0
        || valid_bits > container_bits
    {
        return Err(Error::InvalidArg(
            "invalid extensible container or valid bit count",
        ));
    }
    if valid_bits != container_bits {
        return Err(Error::NotImplemented(
            "different valid bits and container widths are not modelled",
        ));
    }
    let mask = read_u32(bytes, 20);
    if mask != 0 && mask.count_ones() != u32::from(channels) {
        return Err(Error::InvalidArg(
            "the extensible channel mask count is invalid",
        ));
    }
    // Both canonical 5.1 layouts have equivalent channel ordering for this
    // bounded graph; the default mapping treats back and side speakers alike.
    if mask != 0 && !matches!((channels, mask), (1, 0x4) | (2, 0x3) | (6, 0x3f | 0x60f)) {
        return Err(Error::NotImplemented(
            "the extensible speaker layout is not modelled",
        ));
    }
    Ok(tag)
}

fn validate_common(channels: u16, sample_rate: u32) -> Result<(), Error> {
    if channels == 0 || u32::from(channels) > XAUDIO2_MAX_AUDIO_CHANNELS {
        return Err(Error::InvalidArg("the channel count is out of range"));
    }
    if !(XAUDIO2_MIN_SAMPLE_RATE..=XAUDIO2_MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(Error::InvalidArg("the sample rate is out of range"));
    }
    Ok(())
}

/// Parse the fixed 34-byte XMA2 extension to WAVEFORMATEX.
fn parse_xma2(
    bytes: &[u8],
    channels: u16,
    sample_rate: u32,
    align: u16,
    bits: u16,
) -> Result<WaveFormat, Error> {
    if bits != 16 {
        return Err(Error::InvalidArg(
            "XMA2 must use a 16-bit decoded sample width",
        ));
    }
    let wave = WaveFormat {
        format: SampleFormat::Xma2(Xma2Format {
            streams: read_u16(bytes, 18),
            channel_mask: read_u32(bytes, 20),
            samples_encoded: read_u32(bytes, 24),
            bytes_per_block: read_u32(bytes, 28),
            play_begin: read_u32(bytes, 32),
            play_length: read_u32(bytes, 36),
            loop_begin: read_u32(bytes, 40),
            loop_length: read_u32(bytes, 44),
            loop_count: bytes[48],
            encoder_version: bytes[49],
            block_count: read_u16(bytes, 50),
        }),
        channels,
        sample_rate,
        block_align: align,
    };
    wave.validate()?;
    Ok(wave)
}

#[derive(Clone, Copy, Default)]
struct AdpcmChannel {
    coefficients: (i16, i16),
    delta: i128,
    recent: i128,
    older: i128,
}

impl AdpcmChannel {
    fn decode(&mut self, nibble: u8) -> f32 {
        let (first, second) = self.coefficients;
        let prediction = (self.recent * i128::from(first) + self.older * i128::from(second)) / 256;
        let error = i128::from((nibble as i8) << 4 >> 4);
        let sample = (prediction + self.delta * error).clamp(-32_768, 32_767);

        // A step beyond this bound cannot affect a decoded sample. Even if all
        // 510 remaining nibbles shrink it by the smallest factor (230/256),
        // it stays above the largest absolute prediction plus the PCM range.
        // Split the fixed-point multiplication to keep intermediate products
        // within i128 even when a malicious block repeatedly triples the step.
        const MAX_STEP: i128 = 1 << 120;
        let ratio = ADAPTATION[usize::from(nibble)];
        self.delta =
            (self.delta / 256 * ratio + self.delta % 256 * ratio / 256).clamp(16, MAX_STEP);
        self.older = self.recent;
        self.recent = sample;
        sample as f32 / 32_768.0
    }
}

fn decode_adpcm(bytes: &[u8], channels: usize, frames: usize) -> Result<Vec<f32>, Error> {
    let mut state = [AdpcmChannel::default(); 2];
    let mut output = Vec::with_capacity(frames * channels);
    for (channel, state) in state[..channels].iter_mut().enumerate() {
        state.coefficients = *COEFFICIENTS
            .get(usize::from(bytes[channel]))
            .ok_or(Error::InvalidArg("the ADPCM predictor index is invalid"))?;
        state.delta = i128::from(read_u16(bytes, channels + channel * 2));
        if state.delta < 16 {
            return Err(Error::InvalidArg(
                "the ADPCM initial quantization step is too small",
            ));
        }
        state.recent = i128::from(read_i16(bytes, 3 * channels + channel * 2));
        state.older = i128::from(read_i16(bytes, 5 * channels + channel * 2));
        output.push(state.older as f32 / 32_768.0);
    }
    output.extend(
        state[..channels]
            .iter()
            .map(|state| state.recent as f32 / 32_768.0),
    );
    for (index, nibble) in bytes[7 * channels..]
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .enumerate()
    {
        output.push(state[index % channels].decode(nibble));
    }
    output.resize(frames * channels, 0.0);
    Ok(output)
}

// IMA/DVI ADPCM quantization steps, 89 entries. Microsoft Multimedia Data
// Standards Update, April 15, 1994; IMA/DVI APIDIO446 reference algorithm.
const IMA_STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Step index adjustments of the IMA/DVI nibble values.
const IMA_INDEX: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

#[derive(Clone, Copy)]
struct ImaChannel {
    predictor: i32,
    index: i32,
}

impl ImaChannel {
    fn decode(&mut self, nibble: u8) -> i32 {
        let step = IMA_STEPS[self.index as usize];
        let magnitude = usize::from(nibble & 7);
        // diff = step/8 + step/4 * bit0 + step/2 * bit1 + step * bit2.
        let mut diff = step / 8;
        if magnitude & 1 != 0 {
            diff += step / 4;
        }
        if magnitude & 2 != 0 {
            diff += step / 2;
        }
        if magnitude & 4 != 0 {
            diff += step;
        }
        if nibble & 8 != 0 {
            self.predictor -= diff;
        } else {
            self.predictor += diff;
        }
        self.predictor = self.predictor.clamp(-32_768, 32_767);
        self.index = (self.index + IMA_INDEX[usize::from(nibble)]).clamp(0, 88);
        self.predictor
    }
}

/// Decode one IMA/DVI ADPCM block. The block holds a four-byte header per
/// channel (initial predictor, initial step index, one reserved byte), then
/// whole 32-bit words interleaved across channels, eight nibbles per word,
/// the low nibble first. A short terminal block is padded with silence.
fn decode_ima_adpcm(bytes: &[u8], channels: usize, frames: usize) -> Result<Vec<f32>, Error> {
    let mut state = [ImaChannel {
        predictor: 0,
        index: 0,
    }; 2];
    let mut per_channel: Vec<Vec<i32>> = Vec::with_capacity(channels);
    for (channel, state) in state[..channels].iter_mut().enumerate() {
        state.predictor = i32::from(read_i16(bytes, channel * 4));
        let index = bytes[channel * 4 + 2];
        if index > 88 {
            return Err(Error::InvalidArg(
                "the IMA ADPCM initial step index is out of range",
            ));
        }
        state.index = i32::from(index);
        per_channel.push(vec![state.predictor]);
    }
    // Data words proceed in rounds: every channel contributes one four-byte
    // word per round in channel order, eight nibbles per word, low nibble
    // first. Padding nibbles past the frame count of the block are ignored.
    let mut position = 4 * channels;
    while position + 4 * channels <= bytes.len() && per_channel[0].len() < frames {
        for channel in 0..channels {
            for word in 0..4 {
                let byte = bytes[position + channel * 4 + word];
                for nibble in [byte & 0xf, byte >> 4] {
                    if per_channel[channel].len() < frames {
                        let sample = state[channel].decode(nibble);
                        per_channel[channel].push(sample);
                    }
                }
            }
        }
        position += 4 * channels;
    }
    let mut output = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for samples in &per_channel {
            output.push(samples.get(frame).copied().unwrap_or(0) as f32 / 32_768.0);
        }
    }
    Ok(output)
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_i16(bytes: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
