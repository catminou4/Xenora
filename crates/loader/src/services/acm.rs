// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio Compression Manager (`msacm32.dll`).
//!
//! The service follows the documented `acm*` surface of `MSACM.H` and the
//! `WAVEFORMATEX` and `WAVEFORMATEXTENSIBLE` layouts of `mmreg.h`. Streams
//! convert between the documented tags through the codecs of
//! `xenora-audio-codecs`: linear PCM, IEEE float, `WAVE_FORMAT_EXTENSIBLE`,
//! µ-Law, A-Law, IMA ADPCM and Microsoft ADPCM, with an optional polyphase
//! resampling stage and the speaker-layout mixing matrix.
//!
//! Conversion is continuous: a stream keeps its filter state, its decoded
//! frames and its partial input block between calls, so the concatenation of
//! several conversions equals one conversion of the whole input. ADPCM blocks
//! are decoded only when complete and re-encoded only when a whole block is
//! available; the remainder waits for the next call.
//!
//! Measurements are this project's own: nothing here has been compared with
//! the Windows ACM.

use std::sync::LazyLock;
use std::sync::Mutex;

use xenora_audio_codecs::adpcm::{
    decode_ima_block, decode_ms_block, encode_ima_block, encode_ms_block, ima_samples_per_block,
    ms_samples_per_block,
};
use xenora_audio_codecs::g711::{decode_alaw, decode_mulaw, encode_alaw, encode_mulaw};
use xenora_audio_codecs::mix::{ChannelLayout, mix_interleaved};
use xenora_audio_codecs::pcm::{SampleEncoding, decode_sample, encode_sample};
use xenora_audio_codecs::resample::InterleavedResampler;

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};

pub(crate) const MMSYSERR_NOERROR: u32 = 0;
pub(crate) const MMSYSERR_ERROR: u32 = 1;
pub(crate) const MMSYSERR_INVALHANDLE: u32 = 5;
pub(crate) const MMSYSERR_NODRIVER: u32 = 6;
pub(crate) const MMSYSERR_NOMEM: u32 = 7;
pub(crate) const MMSYSERR_NOTSUPPORTED: u32 = 8;
pub(crate) const MMSYSERR_INVALPARAM: u32 = 11;
pub(crate) const MMSYSERR_INVALFORMAT: u32 = 13;

const ACMERR_BASE: u32 = 512;
pub(crate) const ACMERR_NOTPOSSIBLE: u32 = ACMERR_BASE + 0;
pub(crate) const ACMERR_UNPREPARED: u32 = ACMERR_BASE + 2;

pub(crate) const WAVE_FORMAT_PCM: u16 = 0x0001;
pub(crate) const WAVE_FORMAT_ADPCM: u16 = 0x0002;
pub(crate) const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
pub(crate) const WAVE_FORMAT_ALAW: u16 = 0x0006;
pub(crate) const WAVE_FORMAT_MULAW: u16 = 0x0007;
pub(crate) const WAVE_FORMAT_IMA_ADPCM: u16 = 0x0011;
pub(crate) const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

const WAVEFORMATEX_SIZE: u32 = 18;
const WAVEFORMATEXTENSIBLE_SIZE: u32 = 40;

const ACMSTREAMHEADER_SIZE: u32 = 144;
const ACMSTREAMHEADER_STATUSF_PREPARED: u32 = 0x0001_0000;
const ACMSTREAMHEADER_STATUSF_INQUEUE: u32 = 0x0010_0000;
const ACMSTREAMHEADER_STATUSF_DONE: u32 = 0x0020_0000;

const ACM_METRIC_MAX_SIZE_FORMAT: u32 = 50;
const ACM_METRIC_COUNT_DRIVERS: u32 = 1;
const ACM_METRIC_COUNT_CODECS: u32 = 2;

pub(crate) const ACM_FORMATSUGGESTF_WFORMATTAG: u32 = 0x0001_0000;
pub(crate) const ACM_FORMATSUGGESTF_NCHANNELS: u32 = 0x0002_0000;
pub(crate) const ACM_FORMATSUGGESTF_NSAMPLESPERSEC: u32 = 0x0004_0000;
pub(crate) const ACM_FORMATSUGGESTF_WBITSPERSAMPLE: u32 = 0x0008_0000;

/// The standard Microsoft ADPCM predictor pairs from the public format
/// documentation, used when a format carries no coefficient table.
const STANDARD_COEFFICIENTS: [[i16; 2]; 7] = [
    [256, 0],
    [512, -256],
    [0, 0],
    [192, 64],
    [240, 0],
    [460, -208],
    [392, -232],
];

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

/// A parsed `WAVEFORMATEX` or `WAVEFORMATEXTENSIBLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub tag: u16,
    pub channels: u16,
    pub rate: u32,
    pub avg_bytes: u32,
    pub block_align: u16,
    pub bits: u16,
    pub mask: u32,
    pub coefficients: [[i16; 2]; 7],
}

impl Format {
    fn bytes_per_frame(&self) -> usize {
        match self.tag {
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => usize::from(self.channels),
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => 0,
            _ => usize::from(self.channels) * usize::from(self.bits / 8),
        }
    }

    fn encoding(&self) -> Option<SampleEncoding> {
        match (self.tag, self.bits) {
            (WAVE_FORMAT_PCM | WAVE_FORMAT_EXTENSIBLE, 8) => Some(SampleEncoding::U8),
            (WAVE_FORMAT_PCM | WAVE_FORMAT_EXTENSIBLE, 16) => Some(SampleEncoding::I16),
            (WAVE_FORMAT_PCM | WAVE_FORMAT_EXTENSIBLE, 24) => Some(SampleEncoding::I24),
            (WAVE_FORMAT_PCM | WAVE_FORMAT_EXTENSIBLE, 32) => Some(SampleEncoding::I32),
            (WAVE_FORMAT_IEEE_FLOAT, 32) => Some(SampleEncoding::F32),
            _ => None,
        }
    }

    fn is_compressed(&self) -> bool {
        matches!(self.tag, WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM)
    }

    fn frames_per_block(&self) -> Option<usize> {
        match self.tag {
            WAVE_FORMAT_IMA_ADPCM => {
                ima_samples_per_block(usize::from(self.block_align), usize::from(self.channels))
                    .ok()
            }
            WAVE_FORMAT_ADPCM => {
                ms_samples_per_block(usize::from(self.block_align), usize::from(self.channels)).ok()
            }
            _ => None,
        }
    }

    fn layout(&self) -> Option<ChannelLayout> {
        let mask = if self.mask != 0 {
            self.mask
        } else {
            match self.channels {
                1 => 0x4,
                2 => 0x3,
                3 => 0x7,
                4 => 0x33,
                5 => 0x37,
                6 => 0x3F,
                8 => 0x63F,
                _ => return None,
            }
        };
        ChannelLayout::from_mask(mask, self.channels).ok()
    }

    fn validate(&self) -> Result<(), u32> {
        if self.channels == 0 || self.channels > 8 || self.rate == 0 {
            return Err(MMSYSERR_INVALFORMAT);
        }
        match self.tag {
            WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT => {
                if self.encoding().is_none() || self.block_align == 0 {
                    return Err(MMSYSERR_INVALFORMAT);
                }
            }
            WAVE_FORMAT_EXTENSIBLE => {
                if self.encoding().is_none() {
                    return Err(MMSYSERR_INVALFORMAT);
                }
            }
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => {
                if self.bits != 8 {
                    return Err(MMSYSERR_INVALFORMAT);
                }
            }
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => {
                if self.frames_per_block().is_none() {
                    return Err(MMSYSERR_INVALFORMAT);
                }
            }
            _ => return Err(MMSYSERR_NOTSUPPORTED),
        }
        Ok(())
    }

    /// Read a format structure from guest memory.
    pub(crate) fn read(memory: &GuestMemory, address: u64) -> Result<Self, u32> {
        if address == 0 {
            return Err(MMSYSERR_INVALPARAM);
        }
        let tag = memory.read_u16(address).map_err(|_| MMSYSERR_INVALPARAM)?;
        let channels = memory
            .read_u16(address + 2)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let rate = memory
            .read_u32(address + 4)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let avg_bytes = memory
            .read_u32(address + 8)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let block_align = memory
            .read_u16(address + 12)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let bits = memory
            .read_u16(address + 14)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let extra = memory
            .read_u16(address + 16)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let mut mask = 0;
        let mut coefficients = STANDARD_COEFFICIENTS;
        if tag == WAVE_FORMAT_EXTENSIBLE {
            if extra < 22 {
                return Err(MMSYSERR_INVALFORMAT);
            }
            mask = memory
                .read_u32(address + 20)
                .map_err(|_| MMSYSERR_INVALPARAM)?;
            let mut guid = [0u8; 16];
            memory
                .read_bytes(address + 24, &mut guid)
                .map_err(|_| MMSYSERR_INVALPARAM)?;
            if guid != KSDATAFORMAT_SUBTYPE_PCM && guid != KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                return Err(MMSYSERR_NOTSUPPORTED);
            }
        }
        if tag == WAVE_FORMAT_ADPCM && extra >= 4 {
            let count = usize::from(
                memory
                    .read_u16(address + 20)
                    .map_err(|_| MMSYSERR_INVALPARAM)?,
            );
            let count = count.min(7);
            for (index, pair) in coefficients.iter_mut().enumerate().take(count) {
                let at = address + 22 + 4 * index as u64;
                let first = memory.read_u16(at).map_err(|_| MMSYSERR_INVALPARAM)? as i16;
                let second = memory.read_u16(at + 2).map_err(|_| MMSYSERR_INVALPARAM)? as i16;
                *pair = [first, second];
            }
        }
        Ok(Self {
            tag,
            channels,
            rate,
            avg_bytes,
            block_align,
            bits,
            mask,
            coefficients,
        })
    }

    /// Write this format as a `WAVEFORMATEXTENSIBLE` when it needs a mask or a
    /// subformat, and as a `WAVEFORMATEX` otherwise.
    pub(crate) fn write(&self, memory: &mut GuestMemory, address: u64) -> Result<(), u32> {
        let extensible = self.tag == WAVE_FORMAT_EXTENSIBLE;
        memory
            .write_u16(address, self.tag)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u16(address + 2, self.channels)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u32(address + 4, self.rate)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u32(address + 8, self.avg_bytes)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u16(address + 12, self.block_align)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u16(address + 14, self.bits)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        memory
            .write_u16(address + 16, if extensible { 22 } else { 0 })
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        if extensible {
            memory
                .write_u16(address + 18, self.bits)
                .map_err(|_| MMSYSERR_INVALPARAM)?;
            memory
                .write_u32(address + 20, self.mask)
                .map_err(|_| MMSYSERR_INVALPARAM)?;
            let guid = if self.tag == WAVE_FORMAT_IEEE_FLOAT {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                KSDATAFORMAT_SUBTYPE_PCM
            };
            memory
                .write_bytes(address + 24, &guid)
                .map_err(|_| MMSYSERR_INVALPARAM)?;
        }
        Ok(())
    }

    fn frame_bytes(&self) -> u32 {
        self.bytes_per_frame() as u32
    }

    fn suggested_average(&self) -> u32 {
        self.rate * self.frame_bytes().max(1)
    }
}

fn pcm_format(channels: u16, rate: u32, bits: u16) -> Format {
    let align = channels * (bits / 8);
    Format {
        tag: WAVE_FORMAT_PCM,
        channels,
        rate,
        avg_bytes: rate * u32::from(align),
        block_align: align,
        bits,
        mask: 0,
        coefficients: STANDARD_COEFFICIENTS,
    }
}

/// A live conversion stream.
struct Stream {
    source: Format,
    dest: Format,
    resampler: Option<InterleavedResampler>,
    layout_mix: Option<(ChannelLayout, ChannelLayout)>,
    pending_source: Vec<u8>,
    pending_frames: Vec<f32>,
    output_bytes: u64,
}

static STREAMS: LazyLock<Mutex<Vec<Option<Stream>>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn with_stream<T>(handle: u64, f: impl FnOnce(&mut Stream) -> Result<T, u32>) -> Result<T, u32> {
    let mut streams = STREAMS.lock().map_err(|_| MMSYSERR_ERROR)?;
    let index = usize::try_from(handle.wrapping_sub(1)).map_err(|_| MMSYSERR_INVALHANDLE)?;
    let slot = streams.get_mut(index).ok_or(MMSYSERR_INVALHANDLE)?;
    let stream = slot.as_mut().ok_or(MMSYSERR_INVALHANDLE)?;
    f(stream)
}

impl Stream {
    fn new(source: Format, dest: Format) -> Result<Self, u32> {
        let resampler = if source.rate != dest.rate {
            Some(
                InterleavedResampler::new(source.rate, dest.rate, usize::from(dest.channels))
                    .map_err(|_| MMSYSERR_NOTSUPPORTED)?,
            )
        } else {
            None
        };
        let layout_mix = if source.channels != dest.channels {
            let from = source.layout().ok_or(MMSYSERR_NOTSUPPORTED)?;
            let to = dest.layout().ok_or(MMSYSERR_NOTSUPPORTED)?;
            Some((from, to))
        } else {
            None
        };
        Ok(Self {
            source,
            dest,
            resampler,
            layout_mix,
            pending_source: Vec::new(),
            pending_frames: Vec::new(),
            output_bytes: 0,
        })
    }

    /// Decode every complete unit in the pending source bytes.
    fn decode_available(&mut self) -> Result<Vec<f32>, u32> {
        let channels = usize::from(self.source.channels);
        let mut decoded = Vec::new();
        match self.source.tag {
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => {
                for &code in &self.pending_source {
                    let sample = if self.source.tag == WAVE_FORMAT_MULAW {
                        decode_mulaw(code)
                    } else {
                        decode_alaw(code)
                    };
                    decoded.push(f32::from(sample) / 32_768.0);
                }
            }
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => {
                let block = usize::from(self.source.block_align);
                let mut at = 0;
                while at + block <= self.pending_source.len() {
                    let mut samples = Vec::new();
                    let slice = &self.pending_source[at..at + block];
                    let outcome = if self.source.tag == WAVE_FORMAT_IMA_ADPCM {
                        decode_ima_block(slice, channels, &mut samples)
                    } else {
                        decode_ms_block(slice, channels, &self.source.coefficients, &mut samples)
                    };
                    outcome.map_err(|_| MMSYSERR_INVALFORMAT)?;
                    decoded.extend(samples.into_iter().map(|value| f32::from(value) / 32_768.0));
                    at += block;
                }
                self.pending_source.drain(..at);
                return Ok(decoded);
            }
            _ => {
                let encoding = self.source.encoding().ok_or(MMSYSERR_INVALFORMAT)?;
                let width = encoding.bytes();
                let frame = width * channels;
                let mut at = 0;
                while at + frame <= self.pending_source.len() {
                    for channel in 0..channels {
                        let start = at + channel * width;
                        let sample =
                            decode_sample(encoding, &self.pending_source[start..start + width])
                                .map_err(|_| MMSYSERR_INVALFORMAT)?;
                        decoded.push(sample);
                    }
                    at += frame;
                }
                self.pending_source.drain(..at);
                return Ok(decoded);
            }
        }
        // Companded bytes are always complete.
        self.pending_source.clear();
        Ok(decoded)
    }

    fn encode_frames(&self, frames: &[f32], out: &mut Vec<u8>) -> Result<(), u32> {
        let channels = usize::from(self.dest.channels);
        match self.dest.tag {
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => {
                for &sample in frames {
                    let value = (sample.clamp(-1.0, 1.0) * 32_768.0).round() as i32;
                    let value = value.clamp(-32_768, 32_767) as i16;
                    out.push(if self.dest.tag == WAVE_FORMAT_MULAW {
                        encode_mulaw(value)
                    } else {
                        encode_alaw(value)
                    });
                }
                Ok(())
            }
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => {
                let per_block = self.dest.frames_per_block().ok_or(MMSYSERR_INVALFORMAT)?;
                let needed = per_block * channels;
                let mut at = 0;
                while at + needed <= frames.len() {
                    let samples: Vec<i16> = frames[at..at + needed]
                        .iter()
                        .map(|value| (value.clamp(-1.0, 1.0) * 32_768.0).round() as i16)
                        .collect();
                    let outcome = if self.dest.tag == WAVE_FORMAT_IMA_ADPCM {
                        encode_ima_block(
                            &samples,
                            channels,
                            usize::from(self.dest.block_align),
                            out,
                        )
                    } else {
                        encode_ms_block(
                            &samples,
                            channels,
                            &self.dest.coefficients,
                            0,
                            usize::from(self.dest.block_align),
                            out,
                        )
                    };
                    outcome.map_err(|_| MMSYSERR_INVALFORMAT)?;
                    at += needed;
                }
                Ok(())
            }
            _ => {
                let encoding = self.dest.encoding().ok_or(MMSYSERR_INVALFORMAT)?;
                let width = encoding.bytes();
                out.resize(out.len() + frames.len() * width, 0);
                for (index, &sample) in frames.iter().enumerate() {
                    let start = index * width;
                    encode_sample(encoding, sample, &mut out[start..start + width])
                        .map_err(|_| MMSYSERR_INVALFORMAT)?;
                }
                Ok(())
            }
        }
    }

    /// Run one conversion and return the bytes to write to the destination.
    fn convert(&mut self, source: &[u8], capacity: usize) -> Result<Vec<u8>, u32> {
        self.pending_source.extend_from_slice(source);
        let decoded = self.decode_available()?;
        if !decoded.is_empty() {
            let mut frames = decoded;
            if let Some((from, to)) = self.layout_mix {
                let mut mixed = Vec::new();
                mix_interleaved(&frames, from, to, &mut mixed).map_err(|_| MMSYSERR_INVALFORMAT)?;
                frames = mixed;
            }
            if let Some(resampler) = self.resampler.as_mut() {
                let channels = usize::from(self.dest.channels);
                resampler
                    .push_interleaved(&frames)
                    .map_err(|_| MMSYSERR_INVALFORMAT)?;
                let input_frames = frames.len() / channels;
                let wanted = input_frames * usize::try_from(self.dest.rate).unwrap_or(1) * channels
                    / usize::try_from(self.source.rate).unwrap_or(1)
                    + 64 * channels;
                let mut pulled = vec![0.0f32; wanted];
                let filled = resampler.pull_interleaved(&mut pulled);
                self.pending_frames.extend_from_slice(&pulled[..filled]);
            } else {
                self.pending_frames.extend_from_slice(&frames);
            }
        }
        let channels = usize::from(self.dest.channels).max(1);
        let frame_bytes = match self.dest.tag {
            WAVE_FORMAT_MULAW | WAVE_FORMAT_ALAW => channels,
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => {
                self.dest.frames_per_block().unwrap_or(1) * channels
            }
            _ => self.dest.frame_bytes() as usize,
        }
        .max(1);
        let per_block = self.dest.frames_per_block().unwrap_or(1).max(1);
        let frames_fit = if self.dest.is_compressed() {
            capacity / usize::from(self.dest.block_align).max(1) * per_block
        } else {
            capacity / frame_bytes
        };
        let available = self.pending_frames.len() / channels;
        let take = frames_fit.min(available);
        if take == 0 {
            return Ok(Vec::new());
        }
        let samples = &self.pending_frames[..take * channels];
        let mut encoded = Vec::new();
        self.encode_frames(samples, &mut encoded)?;
        self.pending_frames.drain(..take * channels);
        self.output_bytes += encoded.len() as u64;
        Ok(encoded)
    }
}

/// `acmGetVersion` answers version 4.0 in the documented packed form.
pub(crate) fn acm_get_version() -> u64 {
    0x0400_0000
}

/// `acmMetrics` answers the documented metrics of this one-driver service.
pub(crate) fn acm_metrics_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    metric: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    if output == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let value: u32 = match metric as u32 {
        ACM_METRIC_MAX_SIZE_FORMAT => WAVEFORMATEXTENSIBLE_SIZE,
        ACM_METRIC_COUNT_DRIVERS => 1,
        ACM_METRIC_COUNT_CODECS => 6,
        _ => {
            return state.fail(teb, MMSYSERR_NOTSUPPORTED, 0);
        }
    };
    memory.write_u32(output, value).map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmDriverOpen` opens the one built-in driver.
pub(crate) fn acm_driver_open_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle_out: u64,
    _driver: u64,
    _flags: u64,
) -> Result<u64, ExitReason> {
    if handle_out == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    memory.write_u64(handle_out, 1).map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmDriverClose` closes a driver handle.
pub(crate) fn acm_driver_close_typed(
    state: &ServicesState,
    teb: u64,
    handle: u64,
    _flags: u64,
) -> Result<u64, ExitReason> {
    if handle != 1 {
        return state.fail(teb, MMSYSERR_INVALHANDLE, 0);
    }
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// Every enumeration or detail call that would need a guest callback or a
/// richer driver table returns `MMSYSERR_NOTSUPPORTED`, as the published
/// contract allows when no driver provides the information.
pub(crate) fn acm_not_supported_typed(
    state: &ServicesState,
    teb: u64,
    first: u64,
) -> Result<u64, ExitReason> {
    if first == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    Ok(u64::from(MMSYSERR_NOTSUPPORTED))
}

/// `acmFormatSuggest` proposes a destination format for a source format.
pub(crate) fn acm_format_suggest_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    source: u64,
    dest: u64,
    dest_size: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if source == 0 || dest == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let source = match Format::read(memory, source) {
        Ok(format) => format,
        Err(code) => return state.fail(teb, code, 0),
    };
    if let Err(code) = source.validate() {
        return state.fail(teb, code, 0);
    }
    if dest_size < u64::from(WAVEFORMATEX_SIZE) {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let flags = flags as u32;
    let bits = if flags & ACM_FORMATSUGGESTF_WBITSPERSAMPLE != 0 {
        let requested = memory.read_u16(dest + 14).map_err(fault)?;
        if requested != 0 { requested } else { 16 }
    } else {
        16
    };
    let channels =
        if flags & ACM_FORMATSUGGESTF_NCHANNELS != 0 && dest_size >= u64::from(WAVEFORMATEX_SIZE) {
            let requested = memory.read_u16(dest + 2).map_err(fault)?;
            if requested != 0 {
                requested
            } else {
                source.channels
            }
        } else {
            source.channels
        };
    let rate = if flags & ACM_FORMATSUGGESTF_NSAMPLESPERSEC != 0
        && dest_size >= u64::from(WAVEFORMATEX_SIZE)
    {
        let requested = memory.read_u32(dest + 4).map_err(fault)?;
        if requested != 0 {
            requested
        } else {
            source.rate
        }
    } else {
        source.rate
    };
    let tag = if flags & ACM_FORMATSUGGESTF_WFORMATTAG != 0
        && dest_size >= u64::from(WAVEFORMATEX_SIZE)
    {
        let requested = memory.read_u16(dest).map_err(fault)?;
        if requested == 0 {
            WAVE_FORMAT_PCM
        } else {
            requested
        }
    } else {
        WAVE_FORMAT_PCM
    };
    if !matches!(tag, WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT) {
        return state.fail(teb, MMSYSERR_NOTSUPPORTED, 0);
    }
    let bits = if tag == WAVE_FORMAT_IEEE_FLOAT {
        32
    } else {
        bits
    };
    let suggestion = pcm_format(channels, rate, bits);
    let needed = u64::from(if tag == source.tag {
        WAVEFORMATEX_SIZE
    } else {
        WAVEFORMATEX_SIZE
    });
    if dest_size < needed {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    if tag == WAVE_FORMAT_IEEE_FLOAT {
        let mut float = suggestion;
        float.tag = WAVE_FORMAT_IEEE_FLOAT;
        float
            .write(memory, dest)
            .map_err(|_| ExitReason::MemoryFault(MemoryError::Overflow))?;
    } else {
        suggestion
            .write(memory, dest)
            .map_err(|_| ExitReason::MemoryFault(MemoryError::Overflow))?;
    }
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamOpen` validates both formats and opens a conversion stream.
pub(crate) fn acm_stream_open_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle_out: u64,
    source: u64,
    dest: u64,
    _filter: u64,
    _callback: u64,
    _instance: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if handle_out == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let _ = flags;
    let source_format = match Format::read(memory, source) {
        Ok(format) => format,
        Err(code) => return state.fail(teb, code, 0),
    };
    let dest_format = match Format::read(memory, dest) {
        Ok(format) => format,
        Err(code) => return state.fail(teb, code, 0),
    };
    if let Err(code) = source_format.validate() {
        return state.fail(teb, code, 0);
    }
    if let Err(code) = dest_format.validate() {
        return state.fail(teb, code, 0);
    }
    let stream = match Stream::new(source_format, dest_format) {
        Ok(stream) => stream,
        Err(code) => return state.fail(teb, code, 0),
    };
    let mut streams = match STREAMS.lock() {
        Ok(streams) => streams,
        Err(_) => return state.fail(teb, MMSYSERR_ERROR, 0),
    };
    let handle = match streams.iter().position(Option::is_none) {
        Some(index) => {
            streams[index] = Some(stream);
            index as u64 + 1
        }
        None => {
            streams.push(Some(stream));
            streams.len() as u64
        }
    };
    memory.write_u64(handle_out, handle).map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamClose` releases a stream.
pub(crate) fn acm_stream_close_typed(
    state: &ServicesState,
    _memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    _flags: u64,
) -> Result<u64, ExitReason> {
    let mut streams = match STREAMS.lock() {
        Ok(streams) => streams,
        Err(_) => return state.fail(teb, MMSYSERR_ERROR, 0),
    };
    let index = match usize::try_from(handle.wrapping_sub(1)) {
        Ok(index) if index < streams.len() && streams[index].is_some() => index,
        _ => return state.fail(teb, MMSYSERR_INVALHANDLE, 0),
    };
    streams[index] = None;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamSize` answers the destination bytes a source size produces.
pub(crate) fn acm_stream_size_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    source_bytes: u64,
    size_out: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if size_out == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let _ = flags;
    let outcome = with_stream(handle, |stream| {
        let source_bytes = usize::try_from(source_bytes).map_err(|_| MMSYSERR_INVALPARAM)?;
        let frames = if stream.source.is_compressed() {
            let block = usize::from(stream.source.block_align).max(1);
            source_bytes / block * stream.source.frames_per_block().unwrap_or(0)
        } else {
            source_bytes / (stream.source.frame_bytes().max(1) as usize)
        };
        let target = if stream.source.rate != stream.dest.rate {
            ((frames as u64 * u64::from(stream.dest.rate) + u64::from(stream.source.rate) - 1)
                / u64::from(stream.source.rate)) as usize
        } else {
            frames
        };
        let bytes = if stream.dest.is_compressed() {
            let per_block = stream.dest.frames_per_block().unwrap_or(1).max(1);
            ((target + per_block - 1) / per_block) * usize::from(stream.dest.block_align)
        } else {
            target * stream.dest.frame_bytes().max(1) as usize
        };
        Ok(bytes as u32)
    });
    match outcome {
        Ok(size) => {
            memory.write_u32(size_out, size).map_err(fault)?;
            Ok(u64::from(MMSYSERR_NOERROR))
        }
        Err(code) => state.fail(teb, code, 0),
    }
}

fn header_field(memory: &GuestMemory, header: u64, offset: u64) -> Result<u32, u32> {
    memory
        .read_u32(header + offset)
        .map_err(|_| MMSYSERR_INVALPARAM)
}

/// `acmStreamPrepareHeader` validates an `ACMSTREAMHEADER`.
pub(crate) fn acm_stream_prepare_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    header: u64,
    _size: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if header == 0 || flags != 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    if header_field(memory, header, 0).unwrap_or(0) != ACMSTREAMHEADER_SIZE {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let _ = handle;
    let status = header_field(memory, header, 4).unwrap_or(0);
    memory
        .write_u32(
            header + 4,
            status & !ACMSTREAMHEADER_STATUSF_INQUEUE | ACMSTREAMHEADER_STATUSF_PREPARED,
        )
        .map_err(fault)?;
    memory.write_u32(header + 24, 0).map_err(fault)?;
    memory.write_u32(header + 52, 0).map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamUnprepareHeader` clears the prepared flag.
pub(crate) fn acm_stream_unprepare_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    _handle: u64,
    header: u64,
    _size: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if header == 0 || flags != 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let status = header_field(memory, header, 4).unwrap_or(0);
    if status & ACMSTREAMHEADER_STATUSF_PREPARED == 0 {
        return state.fail(teb, ACMERR_UNPREPARED, 0);
    }
    memory
        .write_u32(header + 4, status & !ACMSTREAMHEADER_STATUSF_PREPARED)
        .map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamConvert` converts the prepared header's source bytes.
pub(crate) fn acm_stream_convert_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    handle: u64,
    header: u64,
    _flags: u64,
) -> Result<u64, ExitReason> {
    if header == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let status = header_field(memory, header, 4).unwrap_or(0);
    if status & ACMSTREAMHEADER_STATUSF_PREPARED == 0 {
        return state.fail(teb, ACMERR_UNPREPARED, 0);
    }
    let source = memory.read_u64(header + 16).map_err(fault)?;
    let source_length = header_field(memory, header, 24).unwrap_or(0);
    let dest = memory.read_u64(header + 40).map_err(fault)?;
    let dest_length = header_field(memory, header, 48).unwrap_or(0);
    if source == 0 || dest == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    if source_length == 0 || dest_length == 0 {
        return state.fail(teb, MMSYSERR_INVALPARAM, 0);
    }
    let mut input = vec![0u8; source_length as usize];
    memory.read_bytes(source, &mut input).map_err(fault)?;
    let outcome = with_stream(handle, |stream| {
        stream.convert(&input, dest_length as usize)
    });
    let output = match outcome {
        Ok(output) => output,
        Err(code) => return state.fail(teb, code, 0),
    };
    if output.len() > dest_length as usize {
        return state.fail(teb, ACMERR_NOTPOSSIBLE, 0);
    }
    if !output.is_empty() {
        memory.write_bytes(dest, &output).map_err(fault)?;
    }
    memory
        .write_u32(header + 24, source_length)
        .map_err(fault)?;
    memory
        .write_u32(header + 52, output.len() as u32)
        .map_err(fault)?;
    memory
        .write_u32(
            header + 4,
            (status & !ACMSTREAMHEADER_STATUSF_INQUEUE) | ACMSTREAMHEADER_STATUSF_DONE,
        )
        .map_err(fault)?;
    Ok(u64::from(MMSYSERR_NOERROR))
}

/// `acmStreamMessage` refuses driver messages: this stream has no driver.
pub(crate) fn acm_stream_message_typed(
    state: &ServicesState,
    teb: u64,
    handle: u64,
    _message: u64,
    _param1: u64,
    _param2: u64,
) -> Result<u64, ExitReason> {
    match with_stream(handle, |_| Ok(())) {
        Ok(()) => Ok(u64::from(MMSYSERR_NOTSUPPORTED)),
        Err(code) => state.fail(teb, code, 0),
    }
}

/// Close every stream. Used by tests to start from a clean service.
pub(crate) fn reset() {
    if let Ok(mut streams) = STREAMS.lock() {
        streams.clear();
    }
}
