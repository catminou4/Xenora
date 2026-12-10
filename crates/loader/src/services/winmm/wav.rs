// SPDX-License-Identifier: GPL-3.0-or-later

//! RIFF wave decoding for `winmm`.
//!
//! The chunk reader follows the RIFF container as Microsoft documents it: a
//! `RIFF` form of type `WAVE`, a `fmt ` chunk holding a `WAVEFORMATEX`, and a
//! `data` chunk holding the samples. The samples go through the codecs of
//! `xenora-audio-codecs`, the channel matrix of `xenora_audio_codecs::mix` and
//! the polyphase resampler, so the device queue always holds 48 kHz stereo.

use xenora_audio_codecs::adpcm::{
    decode_ima_block, decode_ms_block, ima_samples_per_block, ms_samples_per_block,
};
use xenora_audio_codecs::g711::{decode_alaw_slice, decode_mulaw_slice};
use xenora_audio_codecs::mix::{ChannelLayout, mix_interleaved};
use xenora_audio_codecs::pcm::{WaveFormat, WaveFormatKind, decode_interleaved};
use xenora_audio_codecs::resample::InterleavedResampler;

use super::{
    DEVICE_CHANNELS, DEVICE_RATE, MAX_DEVICE_FRAMES, MMSYSERR_NOTSUPPORTED, WAVERR_BADFORMAT,
};

/// Largest image `SND_MEMORY` accepts: sixteen mebibytes.
const MAX_IMAGE: usize = 16 * 1024 * 1024;

/// Find a chunk by its four-byte identifier, returning its payload.
fn chunk<'a>(bytes: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let identifier = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?) as usize;
        let start = at + 8;
        let end = start.checked_add(size)?;
        if end > bytes.len() {
            return None;
        }
        if identifier == wanted {
            return Some(&bytes[start..end]);
        }
        // A chunk is padded to an even length.
        at = end + (size & 1);
    }
    None
}

/// The byte length a RIFF image declares, header included.
pub(super) fn declared_length(header: &[u8]) -> Option<usize> {
    if header.len() < 12 || &header[..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }
    let size = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
    let total = size.checked_add(8)?;
    (total <= MAX_IMAGE).then_some(total)
}

/// Decode one complete RIFF image to 48 kHz stereo frames.
pub(super) fn decode(bytes: &[u8]) -> Result<Vec<f32>, u32> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WAVERR_BADFORMAT);
    }
    let header = chunk(bytes, b"fmt ").ok_or(WAVERR_BADFORMAT)?;
    let data = chunk(bytes, b"data").ok_or(WAVERR_BADFORMAT)?;
    let format = WaveFormat::parse(header).map_err(|_| WAVERR_BADFORMAT)?;
    let channels = usize::from(format.channels);
    let mut samples = decode_samples(&format, data)?;
    if !samples.len().is_multiple_of(channels) {
        return Err(WAVERR_BADFORMAT);
    }
    if samples.len() / channels > MAX_DEVICE_FRAMES {
        return Err(MMSYSERR_NOTSUPPORTED);
    }
    let layout = layout_of(&format)?;
    let mut stereo = Vec::new();
    mix_interleaved(&samples, layout, ChannelLayout::Stereo, &mut stereo)
        .map_err(|_| WAVERR_BADFORMAT)?;
    samples = stereo;
    resample(samples, DEVICE_CHANNELS, format.sample_rate)
}

/// Decode the sample bytes of one `fmt ` description.
fn decode_samples(format: &WaveFormat, data: &[u8]) -> Result<Vec<f32>, u32> {
    let channels = usize::from(format.channels);
    let mut samples = Vec::new();
    match format.kind {
        WaveFormatKind::Linear(encoding) => {
            decode_interleaved(encoding, data, &mut samples).map_err(|_| WAVERR_BADFORMAT)?;
        }
        WaveFormatKind::MuLaw => {
            let mut decoded = Vec::new();
            decode_mulaw_slice(data, &mut decoded);
            samples.extend(decoded.into_iter().map(|value| f32::from(value) / 32_768.0));
        }
        WaveFormatKind::ALaw => {
            let mut decoded = Vec::new();
            decode_alaw_slice(data, &mut decoded);
            samples.extend(decoded.into_iter().map(|value| f32::from(value) / 32_768.0));
        }
        WaveFormatKind::ImaAdpcm { .. } => {
            let block = usize::from(format.block_align);
            let frames = ima_samples_per_block(block, channels).map_err(|_| WAVERR_BADFORMAT)?;
            if block == 0 {
                return Err(WAVERR_BADFORMAT);
            }
            for slice in data.chunks_exact(block) {
                let mut block_samples = Vec::with_capacity(frames * channels);
                decode_ima_block(slice, channels, &mut block_samples)
                    .map_err(|_| WAVERR_BADFORMAT)?;
                samples.extend(
                    block_samples
                        .into_iter()
                        .map(|value| f32::from(value) / 32_768.0),
                );
            }
        }
        WaveFormatKind::MsAdpcm { coefficients, .. } => {
            let block = usize::from(format.block_align);
            let frames = ms_samples_per_block(block, channels).map_err(|_| WAVERR_BADFORMAT)?;
            if block == 0 {
                return Err(WAVERR_BADFORMAT);
            }
            for slice in data.chunks_exact(block) {
                let mut block_samples = Vec::with_capacity(frames * channels);
                decode_ms_block(slice, channels, &coefficients, &mut block_samples)
                    .map_err(|_| WAVERR_BADFORMAT)?;
                samples.extend(
                    block_samples
                        .into_iter()
                        .map(|value| f32::from(value) / 32_768.0),
                );
            }
        }
    }
    Ok(samples)
}

/// The speaker layout of a format: its `dwChannelMask`, or the default layout
/// of a count that carries no mask.
fn layout_of(format: &WaveFormat) -> Result<ChannelLayout, u32> {
    let mask = if format.channel_mask != 0 {
        format.channel_mask
    } else {
        match format.channels {
            1 => 0x4,
            2 => 0x3,
            3 => 0x7,
            4 => 0x33,
            5 => 0x37,
            6 => 0x3F,
            8 => 0x63F,
            _ => return Err(MMSYSERR_NOTSUPPORTED),
        }
    };
    ChannelLayout::from_mask(mask, format.channels).map_err(|_| MMSYSERR_NOTSUPPORTED)
}

/// Resample interleaved frames to the device rate, finishing the filter.
fn resample(samples: Vec<f32>, channels: usize, rate: u32) -> Result<Vec<f32>, u32> {
    if rate == DEVICE_RATE {
        return Ok(samples);
    }
    let mut resampler = InterleavedResampler::new(rate, DEVICE_RATE, channels)
        .map_err(|_| MMSYSERR_NOTSUPPORTED)?;
    resampler
        .push_interleaved(&samples)
        .map_err(|_| MMSYSERR_NOTSUPPORTED)?;
    let room = 4096 * channels;
    let mut output = vec![0.0f32; room];
    let mut produced = Vec::new();
    loop {
        let written = resampler.finish_interleaved(&mut output);
        produced.extend_from_slice(&output[..written]);
        if written < room {
            break;
        }
    }
    Ok(produced)
}
