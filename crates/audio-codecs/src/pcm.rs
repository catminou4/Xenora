// SPDX-License-Identifier: GPL-3.0-or-later

//! Linear PCM sample encodings and `WAVE_FORMATEX`-family header parsing.
//!
//! The encodings follow the Microsoft "Multimedia Data Standards Update"
//! (April 1994) and the `WAVE_FORMAT_EXTENSIBLE` description on Microsoft
//! Learn. Samples are normalised so that full scale is 1.0 and the value -1.0
//! is representable; positive full scale maps to the largest positive code.

use crate::CodecError;

/// `WAVE_FORMAT_PCM`.
pub const WAVE_FORMAT_PCM: u16 = 1;
/// `WAVE_FORMAT_ADPCM` (Microsoft ADPCM).
pub const WAVE_FORMAT_ADPCM: u16 = 2;
/// `WAVE_FORMAT_IEEE_FLOAT`.
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// `WAVE_FORMAT_ALAW`.
pub const WAVE_FORMAT_ALAW: u16 = 6;
/// `WAVE_FORMAT_MULAW`.
pub const WAVE_FORMAT_MULAW: u16 = 7;
/// `WAVE_FORMAT_IMA_ADPCM`, also named `WAVE_FORMAT_DVI_ADPCM`.
pub const WAVE_FORMAT_IMA_ADPCM: u16 = 0x0011;
/// `WAVE_FORMAT_EXTENSIBLE`.
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// The fixed tail of the standard `KSDATAFORMAT_SUBTYPE_*` GUIDs, after the
/// little-endian `Data1` tag. `Data1` is 1 for PCM and 3 for IEEE float.
const SUBTYPE_GUID_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// A linear PCM sample encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleEncoding {
    /// Unsigned 8-bit samples with a silence offset of 128.
    U8,
    /// Signed 16-bit little-endian samples.
    I16,
    /// Signed 24-bit little-endian samples packed in three bytes.
    I24,
    /// Signed 32-bit little-endian samples.
    I32,
    /// IEEE binary32 little-endian samples.
    F32,
}

impl SampleEncoding {
    /// Bytes occupied by one sample of this encoding.
    pub const fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
        }
    }

    /// Container width in bits, as `wBitsPerSample` reports it.
    pub const fn bits(self) -> u16 {
        (self.bytes() * 8) as u16
    }

    /// The linear encoding for a `WAVE_FORMAT_PCM` or `WAVE_FORMAT_IEEE_FLOAT`
    /// bit depth, or an explicit refusal for other depths.
    pub fn from_depth(tag: u16, bits: u16) -> Result<Self, CodecError> {
        match (tag, bits) {
            (WAVE_FORMAT_PCM, 8) => Ok(Self::U8),
            (WAVE_FORMAT_PCM, 16) => Ok(Self::I16),
            (WAVE_FORMAT_PCM, 24) => Ok(Self::I24),
            (WAVE_FORMAT_PCM, 32) => Ok(Self::I32),
            (WAVE_FORMAT_IEEE_FLOAT, 32) => Ok(Self::F32),
            (WAVE_FORMAT_IEEE_FLOAT, _) => {
                Err(CodecError::Format("IEEE float samples must be 32 bits"))
            }
            (WAVE_FORMAT_PCM, _) => Err(CodecError::Unsupported(
                "PCM bit depths other than 8, 16, 24 and 32 are not modelled",
            )),
            _ => Err(CodecError::Unsupported(
                "the format tag is not a linear PCM encoding",
            )),
        }
    }
}

/// The codec described by a wave format header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveFormatKind {
    /// Linear PCM or IEEE float samples.
    Linear(SampleEncoding),
    /// ITU-T G.711 µ-law, 8 bits per sample.
    MuLaw,
    /// ITU-T G.711 A-law, 8 bits per sample.
    ALaw,
    /// IMA/DVI ADPCM with four-bit codes.
    ImaAdpcm {
        /// `nSamplesPerBlock`: decoded frames in one block.
        samples_per_block: u32,
    },
    /// Microsoft ADPCM with four-bit codes.
    MsAdpcm {
        /// `nSamplesPerBlock`: decoded frames in one block.
        samples_per_block: u32,
        /// The `aCoef` predictor pairs, in file order.
        coefficients: [[i16; 2]; 7],
    },
}

/// A parsed `WAVEFORMATEX`, `PCMWAVEFORMAT`, `ADPCMWAVEFORMAT` or
/// `WAVEFORMATEXTENSIBLE` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveFormat {
    /// The encoding and its codec parameters.
    pub kind: WaveFormatKind,
    /// `nChannels`.
    pub channels: u16,
    /// `nSamplesPerSec`.
    pub sample_rate: u32,
    /// `nBlockAlign`: bytes in one block, or in one frame for linear PCM.
    pub block_align: u16,
    /// `wBitsPerSample`.
    pub bits_per_sample: u16,
    /// `dwChannelMask` from `WAVEFORMATEXTENSIBLE`, or zero when absent.
    pub channel_mask: u32,
}

impl WaveFormat {
    /// Parse a wave format header from the start of `bytes`.
    ///
    /// A `WAVEFORMATEXTENSIBLE` header whose `SubFormat` is not the standard
    /// PCM or IEEE-float GUID is refused. Different `wValidBitsPerSample` and
    /// container widths are refused because they need a scaling rule this
    /// crate does not model.
    pub fn parse(bytes: &[u8]) -> Result<Self, CodecError> {
        let tag = read_u16(bytes, 0)?;
        let base = if tag == WAVE_FORMAT_PCM { 16 } else { 18 };
        if bytes.len() < base {
            return Err(CodecError::Format("the wave format header is incomplete"));
        }
        let channels = read_u16(bytes, 2)?;
        let sample_rate = read_u32(bytes, 4)?;
        let block_align = read_u16(bytes, 12)?;
        let bits = read_u16(bytes, 14)?;
        let extra = if base == 18 {
            usize::from(read_u16(bytes, 16)?)
        } else {
            0
        };
        let body = 18usize.checked_add(extra).ok_or(CodecError::Format(
            "the wave format extension size overflows",
        ))?;
        if base == 18 && bytes.len() < body {
            return Err(CodecError::Format(
                "the wave format extension is shorter than cbSize",
            ));
        }
        if channels == 0 || sample_rate == 0 || block_align == 0 {
            return Err(CodecError::Format(
                "a wave format needs channels, a sample rate and a block alignment",
            ));
        }
        let mut channel_mask = 0;
        let mut tag = tag;
        if tag == WAVE_FORMAT_EXTENSIBLE {
            if extra != 22 {
                return Err(CodecError::Format(
                    "a WAVEFORMATEXTENSIBLE header needs 22 extension bytes",
                ));
            }
            let valid_bits = read_u16(bytes, 18)?;
            channel_mask = read_u32(bytes, 20)?;
            if channel_mask.count_ones() != u32::from(channels) {
                return Err(CodecError::Format(
                    "dwChannelMask does not name one speaker per channel",
                ));
            }
            if valid_bits == 0 || valid_bits > bits || !bits.is_multiple_of(8) {
                return Err(CodecError::Format(
                    "wValidBitsPerSample is invalid for the container width",
                ));
            }
            if valid_bits != bits {
                return Err(CodecError::Unsupported(
                    "valid bits narrower than the container are not modelled",
                ));
            }
            tag = extensible_subtype(bytes, bits)?;
        }
        let kind = match tag {
            WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT => {
                WaveFormatKind::Linear(SampleEncoding::from_depth(tag, bits)?)
            }
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => {
                if bits != 8 {
                    return Err(CodecError::Format("a G.711 wave format must be 8 bits"));
                }
                if tag == WAVE_FORMAT_MULAW {
                    WaveFormatKind::MuLaw
                } else {
                    WaveFormatKind::ALaw
                }
            }
            WAVE_FORMAT_IMA_ADPCM => {
                if extra != 2 {
                    return Err(CodecError::Format(
                        "an IMA ADPCM header needs a two-byte extension",
                    ));
                }
                if bits != 4 {
                    return Err(CodecError::Unsupported(
                        "IMA ADPCM bit depths other than four are not modelled",
                    ));
                }
                WaveFormatKind::ImaAdpcm {
                    samples_per_block: u32::from(read_u16(bytes, 18)?),
                }
            }
            WAVE_FORMAT_ADPCM => {
                if extra != 32 {
                    return Err(CodecError::Format(
                        "a Microsoft ADPCM header needs a 32-byte extension",
                    ));
                }
                if bits != 4 {
                    return Err(CodecError::Format(
                        "Microsoft ADPCM must use four bits per sample",
                    ));
                }
                let pairs = read_u16(bytes, 20)?;
                if pairs != 7 {
                    return Err(CodecError::Unsupported(
                        "coefficient counts other than seven are not modelled",
                    ));
                }
                let mut coefficients = [[0i16; 2]; 7];
                for (index, pair) in coefficients.iter_mut().enumerate() {
                    pair[0] = read_i16(bytes, 22 + index * 4)?;
                    pair[1] = read_i16(bytes, 24 + index * 4)?;
                }
                WaveFormatKind::MsAdpcm {
                    samples_per_block: u32::from(read_u16(bytes, 18)?),
                    coefficients,
                }
            }
            _ => {
                return Err(CodecError::Unsupported(
                    "the wave format tag is not modelled",
                ));
            }
        };
        let format = Self {
            kind,
            channels,
            sample_rate,
            block_align,
            bits_per_sample: bits,
            channel_mask,
        };
        format.validate()?;
        Ok(format)
    }

    /// Check that the block alignment matches the encoding and channel count.
    pub fn validate(&self) -> Result<(), CodecError> {
        if self.channels == 0 || self.sample_rate == 0 || self.block_align == 0 {
            return Err(CodecError::Format(
                "a wave format needs channels, a sample rate and a block alignment",
            ));
        }
        let channels = u32::from(self.channels);
        let expected = match self.kind {
            WaveFormatKind::Linear(encoding) => channels * encoding.bytes() as u32,
            WaveFormatKind::MuLaw | WaveFormatKind::ALaw => channels,
            WaveFormatKind::ImaAdpcm { samples_per_block } => {
                let words = samples_per_block
                    .checked_sub(1)
                    .ok_or(CodecError::Format("IMA ADPCM needs at least one sample"))?
                    .checked_mul(channels)
                    .ok_or(CodecError::Format("the IMA ADPCM block size overflows"))?;
                if !words.is_multiple_of(8) {
                    return Err(CodecError::Format(
                        "an IMA ADPCM block must hold whole eight-nibble words",
                    ));
                }
                4 * channels + words / 2
            }
            WaveFormatKind::MsAdpcm {
                samples_per_block, ..
            } => {
                let frames = samples_per_block.checked_sub(2).ok_or(CodecError::Format(
                    "Microsoft ADPCM needs two header samples per block",
                ))?;
                let bits = frames.checked_mul(4 * channels).ok_or(CodecError::Format(
                    "the Microsoft ADPCM block size overflows",
                ))?;
                if !bits.is_multiple_of(8) {
                    return Err(CodecError::Format(
                        "a Microsoft ADPCM block must hold whole encoded bytes",
                    ));
                }
                7 * channels + bits / 8
            }
        };
        if expected != u32::from(self.block_align) {
            return Err(CodecError::Format(
                "the block alignment does not match the format",
            ));
        }
        if let WaveFormatKind::Linear(_) = self.kind
            && self.bits_per_sample == 0
        {
            return Err(CodecError::Format("a linear format needs a bit depth"));
        }
        Ok(())
    }

    /// Frames decoded from one complete block. Linear and G.711 formats use one
    /// frame per block.
    pub const fn frames_per_block(&self) -> u32 {
        match self.kind {
            WaveFormatKind::ImaAdpcm { samples_per_block }
            | WaveFormatKind::MsAdpcm {
                samples_per_block, ..
            } => samples_per_block,
            _ => 1,
        }
    }
}

fn extensible_subtype(bytes: &[u8], container_bits: u16) -> Result<u16, CodecError> {
    let tail = bytes
        .get(28..40)
        .ok_or(CodecError::Format("the SubFormat GUID is incomplete"))?;
    if tail != SUBTYPE_GUID_TAIL {
        return Err(CodecError::Unsupported(
            "the WAVEFORMATEXTENSIBLE SubFormat GUID is not modelled",
        ));
    }
    let tag = match read_u32(bytes, 24)? {
        1 => WAVE_FORMAT_PCM,
        3 => WAVE_FORMAT_IEEE_FLOAT,
        _ => {
            return Err(CodecError::Unsupported(
                "the WAVEFORMATEXTENSIBLE SubFormat tag is not modelled",
            ));
        }
    };
    if !container_bits.is_multiple_of(8) {
        return Err(CodecError::Format(
            "a container width must be a whole number of bytes",
        ));
    }
    Ok(tag)
}

/// Decode one sample of `encoding` from the start of `bytes`.
pub fn decode_sample(encoding: SampleEncoding, bytes: &[u8]) -> Result<f32, CodecError> {
    let width = encoding.bytes();
    let raw = bytes
        .get(..width)
        .ok_or(CodecError::Format("a sample is shorter than its encoding"))?;
    Ok(match encoding {
        SampleEncoding::U8 => (i32::from(raw[0]) - 128) as f32 / 128.0,
        SampleEncoding::I16 => i16::from_le_bytes([raw[0], raw[1]]) as f32 / 32_768.0,
        SampleEncoding::I24 => i24_to_i32([raw[0], raw[1], raw[2]]) as f32 / 8_388_608.0,
        SampleEncoding::I32 => {
            i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as f32 / 2_147_483_648.0
        }
        SampleEncoding::F32 => {
            let sample = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if !sample.is_finite() {
                return Err(CodecError::Format("an IEEE float sample is not finite"));
            }
            sample
        }
    })
}

/// Encode one sample into the start of `out`.
///
/// The sample is clamped to -1.0..=1.0 and rounded half away from zero, so
/// every integer code survives an encode/decode round trip. A non-finite
/// sample is refused for every encoding.
pub fn encode_sample(
    encoding: SampleEncoding,
    sample: f32,
    out: &mut [u8],
) -> Result<(), CodecError> {
    if !sample.is_finite() {
        return Err(CodecError::Format("a sample to encode is not finite"));
    }
    if out.len() < encoding.bytes() {
        return Err(CodecError::Format("the output is shorter than one sample"));
    }
    match encoding {
        SampleEncoding::U8 => {
            let code = (sample.clamp(-1.0, 1.0) * 128.0).round() as i32 + 128;
            out[0] = code.clamp(0, 255) as u8;
        }
        SampleEncoding::I16 => {
            let code = (sample.clamp(-1.0, 1.0) * 32_768.0).round() as i32;
            out[..2].copy_from_slice(&(code.clamp(-32_768, 32_767) as i16).to_le_bytes());
        }
        SampleEncoding::I24 => {
            let code = (f64::from(sample.clamp(-1.0, 1.0)) * 8_388_608.0).round();
            let code = code.clamp(-8_388_608.0, 8_388_607.0) as i32;
            out[..3].copy_from_slice(&i32_to_i24(code));
        }
        SampleEncoding::I32 => {
            let code = (f64::from(sample.clamp(-1.0, 1.0)) * 2_147_483_648.0).round();
            let code = code.clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
            out[..4].copy_from_slice(&code.to_le_bytes());
        }
        SampleEncoding::F32 => out[..4].copy_from_slice(&sample.to_le_bytes()),
    }
    Ok(())
}

/// Decode every sample in `bytes` and append the normalised values to `out`.
pub fn decode_interleaved(
    encoding: SampleEncoding,
    bytes: &[u8],
    out: &mut Vec<f32>,
) -> Result<(), CodecError> {
    let width = encoding.bytes();
    if !bytes.len().is_multiple_of(width) {
        return Err(CodecError::Format(
            "the byte length is not a whole number of samples",
        ));
    }
    out.reserve(bytes.len() / width);
    for raw in bytes.chunks_exact(width) {
        out.push(decode_sample(encoding, raw)?);
    }
    Ok(())
}

/// Encode every sample in `samples` and append the bytes to `out`.
pub fn encode_interleaved(
    encoding: SampleEncoding,
    samples: &[f32],
    out: &mut Vec<u8>,
) -> Result<(), CodecError> {
    let width = encoding.bytes();
    out.reserve(samples.len() * width);
    let mut scratch = [0u8; 4];
    for &sample in samples {
        encode_sample(encoding, sample, &mut scratch)?;
        out.extend_from_slice(&scratch[..width]);
    }
    Ok(())
}

fn i24_to_i32(bytes: [u8; 3]) -> i32 {
    i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8
}

fn i32_to_i24(value: i32) -> [u8; 3] {
    let bytes = value.to_le_bytes();
    [bytes[0], bytes[1], bytes[2]]
}

fn read_u16(bytes: &[u8], at: usize) -> Result<u16, CodecError> {
    let raw = bytes
        .get(at..at + 2)
        .ok_or(CodecError::Format("the wave format header is incomplete"))?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_i16(bytes: &[u8], at: usize) -> Result<i16, CodecError> {
    Ok(read_u16(bytes, at)? as i16)
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, CodecError> {
    let raw = bytes
        .get(at..at + 4)
        .ok_or(CodecError::Format("the wave format header is incomplete"))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}
