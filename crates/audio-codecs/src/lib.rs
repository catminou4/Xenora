// SPDX-License-Identifier: GPL-3.0-or-later

//! Original, safe Rust audio codecs for the Xenora guest audio path.
//!
//! The crate implements only behaviour that public documentation describes:
//! linear PCM sample encodings and `WAVE_FORMAT_EXTENSIBLE`, ITU-T G.711
//! companding, IMA and Microsoft ADPCM block codecs, a polyphase windowed-sinc
//! resampler with continuous streaming state, a speaker-layout mixing matrix,
//! and a streaming FLAC decoder for RFC 9639. It has no C dependency, no unsafe
//! code and no host-specific acceleration, so it builds for
//! `aarch64-apple-darwin` without Rosetta.
//!
//! Every codec is checked against an independent Python oracle in
//! `tests/codecs_oracle.py`. The oracle re-derives its expectations from the
//! published tables; it does not run the Rust code to obtain its answers.
//!
//! Public documentation used:
//!
//! - ITU-T Recommendation G.711 (1988), Tables 1a and 2a: A-law and µ-law
//!   segment boundaries, quantisation steps and the encoded bit order.
//! - Microsoft "Multimedia Data Standards Update", April 1994: the
//!   `WAVEFORMATEX`, `ADPCMWAVEFORMAT` and `WAVEFORMATEXTENSIBLE` structures,
//!   the standard Microsoft ADPCM predictor pairs, and the ADPCM block framing.
//! - Microsoft Learn, "IMA ADPCM" and "WAVE_FORMAT_EXTENSIBLE" `SubFormat`
//!   GUIDs and `dwChannelMask` speaker positions.
//! - RFC 9639, the FLAC specification: stream layout, metadata blocks, frame
//!   headers, subframes, residual coding and the two frame checksums.
//!
//! This crate decodes bytes. It does not read guest memory, open files or
//! perform device I/O. Nothing here has been compared with Windows, Xbox or a
//! commercial game.

#![deny(missing_docs)]

pub mod adpcm;
pub mod flac;
pub mod g711;
pub mod midi;
pub mod mix;
pub mod ogg;
pub mod pcm;
pub mod resample;
pub mod sf2;
pub mod synth;
pub mod vorbis;

/// A refused or malformed audio input.
///
/// The variants separate a malformed input, which the caller can fix, from a
/// well-formed input that this crate does not model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    /// The input is malformed or internally inconsistent.
    Format(&'static str),
    /// The input is well formed but outside the modelled subset.
    Unsupported(&'static str),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(message) => write!(f, "malformed audio input: {message}"),
            Self::Unsupported(message) => write!(f, "unsupported audio input: {message}"),
        }
    }
}

impl std::error::Error for CodecError {}
