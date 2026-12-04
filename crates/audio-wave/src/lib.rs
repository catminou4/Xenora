// SPDX-License-Identifier: GPL-3.0-or-later

//! Original bounded RIFF/WAVE audio file utilities.
//!
//! The crate parses and writes canonical little-endian RIFF/WAVE byte streams
//! containing uncompressed PCM8, PCM16, packed PCM24, PCM32 or IEEE float32
//! interleaved audio. It is intended for independently generated captures,
//! fixtures and developer tooling. It is not a streaming compressed-audio
//! decoder and does not implement ADPCM, XMA, XMA2, WMA or a guest WAVEFORMAT
//! ABI.
//!
//! Public format references:
//!
//! - Microsoft Learn, [`WAVEFORMATEX`](https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatex)
//!   for the base wave-format fields.
//! - Microsoft Learn, [`WAVEFORMATEXTENSIBLE`](https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatextensible)
//!   for the extension size, valid-bits, channel-mask and subformat layout.
//! - Microsoft Learn, [Waveform Audio File Format](https://learn.microsoft.com/en-us/windows/win32/multimedia/waveform-audio-file-format)
//!   for public RIFF/WAVE chunk structure.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::fmt;

/// Minimum sample rate accepted by the file utilities.
pub const MIN_SAMPLE_RATE: u32 = 8_000;
/// Maximum sample rate accepted by the file utilities.
pub const MAX_SAMPLE_RATE: u32 = 384_000;
/// Maximum interleaved channel count accepted by the file utilities.
pub const MAX_CHANNELS: usize = 8;
/// Maximum input or output file size accepted by these bounded utilities.
pub const MAX_WAVE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum decoded interleaved samples, bounding allocation to 32 MiB of
/// `f32` audio before container overhead.
pub const MAX_DECODED_SAMPLES: usize = 8_388_608;

const TAG_PCM: u16 = 0x0001;
const TAG_IEEE_FLOAT: u16 = 0x0003;
const TAG_EXTENSIBLE: u16 = 0xfffe;
const EXTENSIBLE_MIN_SIZE: usize = 40;
const KSDATAFORMAT_GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// Error reported by RIFF/WAVE validation, decoding or encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveError {
    /// The byte stream is not a complete canonical little-endian RIFF/WAVE
    /// file or violates chunk boundaries/padding.
    InvalidRiff,
    /// The wave-format tag, bit depth, extension subtype or another format
    /// feature is outside the supported uncompressed subset.
    UnsupportedFormat,
    /// The format chunk is internally inconsistent or malformed.
    MalformedFormat,
    /// The data chunk is truncated, misaligned or inconsistent with the
    /// validated format.
    MalformedData,
    /// The input or requested output exceeds the crate's bounded size.
    TooLarge,
    /// A sample rate is outside the supported bounded range.
    InvalidSampleRate,
    /// A channel count is zero or above the supported bound.
    InvalidChannelCount,
    /// A sample buffer is not a whole number of interleaved frames or exceeds
    /// the supported bound.
    InvalidBuffer,
    /// Floating-point input or decoded data is NaN or infinite.
    NonFiniteInput,
}

impl fmt::Display for WaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRiff => f.write_str("invalid canonical RIFF/WAVE byte stream"),
            Self::UnsupportedFormat => f.write_str("unsupported RIFF/WAVE audio format"),
            Self::MalformedFormat => f.write_str("malformed RIFF/WAVE format chunk"),
            Self::MalformedData => f.write_str("malformed RIFF/WAVE data chunk"),
            Self::TooLarge => f.write_str("RIFF/WAVE input or output exceeds the size bound"),
            Self::InvalidSampleRate => f.write_str("sample rate is outside the supported range"),
            Self::InvalidChannelCount => {
                f.write_str("channel count is outside the supported range")
            }
            Self::InvalidBuffer => f.write_str("sample buffer is not a whole bounded frame set"),
            Self::NonFiniteInput => f.write_str("audio samples must be finite"),
        }
    }
}

impl std::error::Error for WaveError {}

/// Result type used by this crate.
pub type Result<T> = std::result::Result<T, WaveError>;

/// Uncompressed audio encoding represented by a RIFF/WAVE stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveEncoding {
    /// Unsigned 8-bit integer PCM. Zero amplitude is byte value 128.
    Pcm8,
    /// Signed little-endian 16-bit integer PCM.
    Pcm16,
    /// Signed little-endian packed 24-bit integer PCM.
    Pcm24,
    /// Signed little-endian 32-bit integer PCM.
    Pcm32,
    /// Little-endian IEEE-754 binary32 samples.
    Float32,
}

impl WaveEncoding {
    /// Returns the number of container bits per sample.
    pub fn bits_per_sample(self) -> u16 {
        match self {
            Self::Pcm8 => 8,
            Self::Pcm16 => 16,
            Self::Pcm24 => 24,
            Self::Pcm32 | Self::Float32 => 32,
        }
    }

    fn bytes_per_sample(self) -> usize {
        usize::from(self.bits_per_sample() / 8)
    }

    fn wave_tag(self) -> u16 {
        match self {
            Self::Float32 => TAG_IEEE_FLOAT,
            _ => TAG_PCM,
        }
    }
}

/// Decoded RIFF/WAVE metadata and normalized interleaved audio.
///
/// Integer PCM is normalized by the negative full-scale magnitude (`128`,
/// `32768`, `8_388_608` or `2_147_483_648`). Positive full scale therefore
/// approaches but does not exactly reach `+1.0`, while negative full scale is
/// exactly `-1.0`.
#[derive(Clone, Debug, PartialEq)]
pub struct WaveData {
    /// Decoded uncompressed encoding.
    pub encoding: WaveEncoding,
    /// Sample rate in hertz.
    pub sample_rate: u32,
    /// Number of interleaved channels.
    pub channels: usize,
    /// Number of complete frames in `samples`.
    pub frames: usize,
    /// WAVEFORMATEXTENSIBLE channel mask, when present and nonzero.
    pub channel_mask: Option<u32>,
    /// Normalized finite interleaved `f32` samples.
    pub samples: Vec<f32>,
}

/// Decodes a complete canonical little-endian RIFF/WAVE byte stream into
/// normalized interleaved `f32` samples.
///
/// Parsing is intentionally strict: the declared RIFF size must exactly match
/// the input length, chunk padding must be present, one `fmt ` chunk must
/// precede exactly one `data` chunk, and PCM bits must fill their container.
/// Unknown well-formed chunks are ignored. WAVEFORMATEXTENSIBLE is accepted
/// only for PCM or IEEE-float subtypes whose valid bits equal the container
/// width; 24-in-32-bit containers and compressed codecs are explicitly
/// unsupported.
pub fn decode_interleaved(bytes: &[u8]) -> Result<WaveData> {
    if bytes.len() > MAX_WAVE_BYTES {
        return Err(WaveError::TooLarge);
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WaveError::InvalidRiff);
    }
    let riff_size = read_u32(bytes, 4)? as usize;
    if riff_size != bytes.len() - 8 {
        return Err(WaveError::InvalidRiff);
    }

    let mut format = None;
    let mut data = None;
    let mut position = 12usize;
    while position < bytes.len() {
        if position + 8 > bytes.len() {
            return Err(WaveError::InvalidRiff);
        }
        let id = &bytes[position..position + 4];
        let size = read_u32(bytes, position + 4)? as usize;
        let start = position + 8;
        let end = start.checked_add(size).ok_or(WaveError::InvalidRiff)?;
        if end > bytes.len() {
            return Err(WaveError::InvalidRiff);
        }
        let padded_end = end.checked_add(size % 2).ok_or(WaveError::InvalidRiff)?;
        if padded_end > bytes.len() {
            return Err(WaveError::InvalidRiff);
        }
        match id {
            b"fmt " => {
                if format.is_some() || data.is_some() {
                    return Err(WaveError::InvalidRiff);
                }
                format = Some(parse_format(&bytes[start..end])?);
            }
            b"data" => {
                if format.is_none() || data.is_some() {
                    return Err(WaveError::InvalidRiff);
                }
                data = Some(&bytes[start..end]);
            }
            _ => {}
        }
        position = padded_end;
    }
    if position != bytes.len() {
        return Err(WaveError::InvalidRiff);
    }
    let format = format.ok_or(WaveError::InvalidRiff)?;
    let data = data.ok_or(WaveError::InvalidRiff)?;

    if data.len() % format.block_align != 0 {
        return Err(WaveError::MalformedData);
    }
    let frames = data.len() / format.block_align;
    let sample_count = frames
        .checked_mul(format.channels)
        .ok_or(WaveError::TooLarge)?;
    if sample_count > MAX_DECODED_SAMPLES {
        return Err(WaveError::TooLarge);
    }

    let mut samples = Vec::with_capacity(sample_count);
    let bytes_per_sample = format.encoding.bytes_per_sample();
    for frame in 0..frames {
        for channel in 0..format.channels {
            let offset = frame * format.block_align + channel * bytes_per_sample;
            let sample = match format.encoding {
                WaveEncoding::Pcm8 => (f64::from(data[offset]) - 128.0) / 128.0,
                WaveEncoding::Pcm16 => {
                    f64::from(i16::from_le_bytes([data[offset], data[offset + 1]])) / 32_768.0
                }
                WaveEncoding::Pcm24 => {
                    let raw = u32::from(data[offset])
                        | u32::from(data[offset + 1]) << 8
                        | u32::from(data[offset + 2]) << 16;
                    f64::from(((raw << 8) as i32) >> 8) / 8_388_608.0
                }
                WaveEncoding::Pcm32 => {
                    f64::from(i32::from_le_bytes([
                        data[offset],
                        data[offset + 1],
                        data[offset + 2],
                        data[offset + 3],
                    ])) / 2_147_483_648.0
                }
                WaveEncoding::Float32 => f64::from(f32::from_le_bytes([
                    data[offset],
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                ])),
            };
            if !sample.is_finite() {
                return Err(WaveError::NonFiniteInput);
            }
            samples.push(sample as f32);
        }
    }

    Ok(WaveData {
        encoding: format.encoding,
        sample_rate: format.sample_rate,
        channels: format.channels,
        frames,
        channel_mask: format.channel_mask,
        samples,
    })
}

/// Encodes finite normalized interleaved `f32` samples as a canonical
/// uncompressed little-endian RIFF/WAVE byte stream.
///
/// Integer conversion clamps input to `-1.0..=1.0`, rounds to the nearest
/// integer code, scales negative full scale to the exact negative code and
/// positive full scale to the maximum positive code. No dithering is applied.
pub fn encode_interleaved(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
    encoding: WaveEncoding,
) -> Result<Vec<u8>> {
    validate_stream_parameters(samples, channels, sample_rate)?;
    let frames = samples.len() / channels;
    let bytes_per_sample = encoding.bytes_per_sample();
    let block_align = channels * bytes_per_sample;
    let data_size = frames.checked_mul(block_align).ok_or(WaveError::TooLarge)?;
    let padding = data_size % 2;
    let riff_size = 36usize
        .checked_add(data_size)
        .and_then(|size| size.checked_add(padding))
        .ok_or(WaveError::TooLarge)?;
    let file_size = riff_size + 8;
    if file_size > MAX_WAVE_BYTES || riff_size > u32::MAX as usize {
        return Err(WaveError::TooLarge);
    }

    let mut output = Vec::with_capacity(file_size);
    output.extend_from_slice(b"RIFF");
    output.extend_from_slice(&(riff_size as u32).to_le_bytes());
    output.extend_from_slice(b"WAVEfmt ");
    output.extend_from_slice(&16u32.to_le_bytes());
    output.extend_from_slice(&encoding.wave_tag().to_le_bytes());
    output.extend_from_slice(&(channels as u16).to_le_bytes());
    output.extend_from_slice(&sample_rate.to_le_bytes());
    output.extend_from_slice(&(sample_rate * block_align as u32).to_le_bytes());
    output.extend_from_slice(&(block_align as u16).to_le_bytes());
    output.extend_from_slice(&encoding.bits_per_sample().to_le_bytes());
    output.extend_from_slice(b"data");
    output.extend_from_slice(&(data_size as u32).to_le_bytes());

    for sample in samples {
        let value = f64::from(*sample).clamp(-1.0, 1.0);
        match encoding {
            WaveEncoding::Pcm8 => {
                output.push((value.mul_add(127.5, 127.5)).round().clamp(0.0, 255.0) as u8)
            }
            WaveEncoding::Pcm16 => {
                let code = integer_code(value, 32_768.0, 32_767.0) as i16;
                output.extend_from_slice(&code.to_le_bytes());
            }
            WaveEncoding::Pcm24 => {
                let code = integer_code(value, 8_388_608.0, 8_388_607.0) as i32;
                output.push((code & 0xff) as u8);
                output.push(((code >> 8) & 0xff) as u8);
                output.push(((code >> 16) & 0xff) as u8);
            }
            WaveEncoding::Pcm32 => {
                let code = integer_code(value, 2_147_483_648.0, 2_147_483_647.0) as i32;
                output.extend_from_slice(&code.to_le_bytes());
            }
            WaveEncoding::Float32 => output.extend_from_slice(&sample.to_le_bytes()),
        }
    }
    if padding != 0 {
        output.push(0);
    }
    debug_assert_eq!(output.len(), file_size);
    Ok(output)
}

fn integer_code(value: f64, negative_scale: f64, positive_scale: f64) -> i64 {
    if value.is_sign_negative() {
        (value * negative_scale).round() as i64
    } else {
        (value * positive_scale).round() as i64
    }
}

fn validate_stream_parameters(samples: &[f32], channels: usize, sample_rate: u32) -> Result<()> {
    validate_sample_rate(sample_rate)?;
    validate_channels(channels)?;
    if !samples.len().is_multiple_of(channels) || samples.len() > MAX_DECODED_SAMPLES {
        return Err(WaveError::InvalidBuffer);
    }
    if samples.iter().any(|sample| !sample.is_finite()) {
        return Err(WaveError::NonFiniteInput);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Format {
    encoding: WaveEncoding,
    sample_rate: u32,
    channels: usize,
    block_align: usize,
    channel_mask: Option<u32>,
}

fn parse_format(bytes: &[u8]) -> Result<Format> {
    if bytes.len() < 16 {
        return Err(WaveError::MalformedFormat);
    }
    let tag = read_u16(bytes, 0)?;
    let channels = usize::from(read_u16(bytes, 2)?);
    let sample_rate = read_u32(bytes, 4)?;
    let average_bytes = read_u32(bytes, 8)?;
    let block_align = usize::from(read_u16(bytes, 12)?);
    let bits_per_sample = read_u16(bytes, 14)?;
    validate_sample_rate(sample_rate)?;
    validate_channels(channels)?;

    let mut channel_mask = None;
    let encoding = match tag {
        TAG_PCM => match bits_per_sample {
            8 => WaveEncoding::Pcm8,
            16 => WaveEncoding::Pcm16,
            24 => WaveEncoding::Pcm24,
            32 => WaveEncoding::Pcm32,
            _ => return Err(WaveError::UnsupportedFormat),
        },
        TAG_IEEE_FLOAT => {
            if bits_per_sample != 32 {
                return Err(WaveError::UnsupportedFormat);
            }
            WaveEncoding::Float32
        }
        TAG_EXTENSIBLE => {
            if bytes.len() < EXTENSIBLE_MIN_SIZE {
                return Err(WaveError::MalformedFormat);
            }
            let extension_size = usize::from(read_u16(bytes, 16)?);
            if extension_size < 22 || 18 + extension_size > bytes.len() {
                return Err(WaveError::MalformedFormat);
            }
            let valid_bits = read_u16(bytes, 18)?;
            if valid_bits != bits_per_sample {
                return Err(WaveError::UnsupportedFormat);
            }
            let mask = read_u32(bytes, 20)?;
            if mask != 0 {
                if mask.count_ones() as usize != channels {
                    return Err(WaveError::MalformedFormat);
                }
                channel_mask = Some(mask);
            }
            let subtype_tag = read_u16(bytes, 24)?;
            if bytes[26..40] != KSDATAFORMAT_GUID_TAIL {
                return Err(WaveError::UnsupportedFormat);
            }
            match subtype_tag {
                TAG_PCM => match bits_per_sample {
                    8 => WaveEncoding::Pcm8,
                    16 => WaveEncoding::Pcm16,
                    24 => WaveEncoding::Pcm24,
                    32 => WaveEncoding::Pcm32,
                    _ => return Err(WaveError::UnsupportedFormat),
                },
                TAG_IEEE_FLOAT if bits_per_sample == 32 => WaveEncoding::Float32,
                _ => return Err(WaveError::UnsupportedFormat),
            }
        }
        _ => return Err(WaveError::UnsupportedFormat),
    };

    let expected_align = channels * encoding.bytes_per_sample();
    if block_align != expected_align {
        return Err(WaveError::MalformedFormat);
    }
    if average_bytes != sample_rate * expected_align as u32 {
        return Err(WaveError::MalformedFormat);
    }

    Ok(Format {
        encoding,
        sample_rate,
        channels,
        block_align,
        channel_mask,
    })
}

fn validate_sample_rate(sample_rate: u32) -> Result<()> {
    if (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        Ok(())
    } else {
        Err(WaveError::InvalidSampleRate)
    }
}

fn validate_channels(channels: usize) -> Result<()> {
    if (1..=MAX_CHANNELS).contains(&channels) {
        Ok(())
    } else {
        Err(WaveError::InvalidChannelCount)
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset.checked_add(2).ok_or(WaveError::InvalidRiff)?;
    let bytes = bytes.get(offset..end).ok_or(WaveError::InvalidRiff)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset.checked_add(4).ok_or(WaveError::InvalidRiff)?;
    let bytes = bytes.get(offset..end).ok_or(WaveError::InvalidRiff)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}
