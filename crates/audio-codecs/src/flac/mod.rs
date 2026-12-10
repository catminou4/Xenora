// SPDX-License-Identifier: GPL-3.0-or-later

//! Clean-room FLAC decoder for RFC 9639.
//!
//! The decoder accepts a byte stream in arbitrary chunks and yields one
//! decoded frame at a time. It covers the whole RFC 9639 stream format:
//!
//! - the `fLaC` marker and every metadata block type, including STREAMINFO,
//!   padding, application, seek table, Vorbis comment, cuesheet, picture and
//!   reserved block types, with the last-block flag honoured;
//! - frame headers with fixed or variable block size numbering, the block
//!   size and sample rate tables, the uncommon block size and sample rate
//!   fields, every channel assignment and every bit depth code;
//! - the UTF-8-like coded frame and sample numbers, with minimal-length
//!   validation and the coded-number limits;
//! - CRC-8 over the frame header and CRC-16 over the whole frame;
//! - CONSTANT, VERBATIM, FIXED (orders 0 to 4) and LPC (orders 1 to 32)
//!   subframes, wasted bits, 4-bit and 5-bit Rice partitions, escaped
//!   partitions, and the left/side, side/right and mid/side stereo
//!   assignments;
//! - bit depths from 4 to 32 bits, including non-byte-aligned 12-bit and
//!   20-bit depths, and one to eight channels.
//!
//! ## Streaming
//!
//! [`FlacDecoder::push`] appends bytes and
//! [`FlacDecoder::decode_next`] returns `Ok(Some(frame))` when one complete
//! frame is decoded, `Ok(None)` when more bytes are needed, and `Err` for a
//! malformed stream. The decoded PCM is available through
//! [`FlacDecoder::samples`]. Pushing the same stream in one chunk or in many
//! chunks produces identical PCM, because a frame is only decoded when every
//! byte of it has arrived.
//!
//! ## Bounds
//!
//! - The decoder keeps one contiguous input buffer and discards consumed
//!   bytes, so memory follows the largest pending frame, not the stream.
//! - Per-frame scratch buffers are reused; no allocation happens per sample.
//! - Block sizes above 65535, channel counts above eight and bit depths
//!   outside 4..=32 are refused.
//! - The MD5 checksum of the STREAMINFO block is parsed but not verified,
//!   and the picture payload is validated for length but not retained.
//! - The Sample Rate bits value zero falls back to the STREAMINFO rate, as
//!   the RFC requires; a zero rate with audio present is refused.
//!
//! The decoder was checked against real encoder output on one machine: 30
//! tracks of a commercial soundtrack installed locally, 29 at 24-bit and one
//! at 16-bit, all 44.1 kHz stereo with a 4096-sample block size. Every track
//! decoded to PCM whose MD5 matches the signature its encoder stored in
//! STREAMINFO, and whose samples match the output of Apple's own FLAC decoder.
//! Those files stay on that machine and are not part of this repository. No
//! comparison with libFLAC, FFmpeg or the `flac` tool was made.

mod bitreader;
mod crc;
mod frame;
mod metadata;

pub use frame::{BlockingStrategy, ChannelAssignment, FrameInfo};
pub use metadata::{
    CueIndex, CueSheet, CueTrack, MetadataBlock, Picture, SeekPoint, StreamInfo, VorbisComment,
};

/// A refused or incomplete FLAC input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlacError {
    /// The input ends inside a unit that must be complete and is not a
    /// violation by itself. The same bytes may become valid when more
    /// arrive.
    Truncated,
    /// The input violates RFC 9639.
    Format(&'static str),
    /// The input is well formed but outside the modelled subset.
    Unsupported(&'static str),
}

impl std::fmt::Display for FlacError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "the FLAC input is incomplete"),
            Self::Format(message) => write!(f, "malformed FLAC stream: {message}"),
            Self::Unsupported(message) => write!(f, "unsupported FLAC stream: {message}"),
        }
    }
}

impl std::error::Error for FlacError {}

/// Where the decoder is in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Marker,
    Metadata,
    Frames,
}

/// An incremental FLAC decoder.
pub struct FlacDecoder {
    input: Vec<u8>,
    consumed: usize,
    stage: Stage,
    stream_info: Option<StreamInfo>,
    metadata: Vec<MetadataBlock>,
    frames: frame::FrameDecoder,
    frame: Option<FrameInfo>,
}

impl FlacDecoder {
    /// Create a decoder that has not seen any input.
    pub const fn new() -> Self {
        Self {
            input: Vec::new(),
            consumed: 0,
            stage: Stage::Marker,
            stream_info: None,
            metadata: Vec::new(),
            frames: frame::FrameDecoder::new(),
            frame: None,
        }
    }

    /// Append bytes to the stream. Consumed bytes are discarded once enough
    /// have accumulated, so the buffer stays near one frame in size.
    pub fn push(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
        if self.consumed >= 65_536 {
            self.input.drain(..self.consumed);
            self.consumed = 0;
        }
    }

    /// Decode the next frame, or report that more bytes are needed.
    ///
    /// `Ok(Some(frame))` reports one decoded frame whose PCM
    /// [`samples`](Self::samples) returns. `Ok(None)` means the buffered bytes
    /// end inside the marker, a metadata block or a frame.
    pub fn decode_next(&mut self) -> Result<Option<&FrameInfo>, FlacError> {
        loop {
            match self.stage {
                Stage::Marker => {
                    if self.available() < 4 {
                        return Ok(None);
                    }
                    if &self.input[self.consumed..self.consumed + 4] != b"fLaC" {
                        return Err(FlacError::Format(
                            "the stream does not start with the fLaC marker",
                        ));
                    }
                    self.consumed += 4;
                    self.stage = Stage::Metadata;
                }
                Stage::Metadata => {
                    if self.available() < 4 {
                        return Ok(None);
                    }
                    let header = &self.input[self.consumed..self.consumed + 4];
                    let last = header[0] & 0x80 != 0;
                    let kind = header[0] & 0x7F;
                    let length = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
                    if kind == 127 {
                        return Err(FlacError::Format("metadata block type 127 is forbidden"));
                    }
                    if self.metadata.is_empty() && kind != 0 {
                        return Err(FlacError::Format(
                            "the first metadata block is not streaminfo",
                        ));
                    }
                    if kind == 0 && !self.metadata.is_empty() {
                        return Err(FlacError::Format(
                            "the stream has more than one streaminfo block",
                        ));
                    }
                    if self.available() < 4 + length {
                        return Ok(None);
                    }
                    let data = &self.input[self.consumed + 4..self.consumed + 4 + length];
                    let block = metadata::parse(kind, data)?;
                    if let MetadataBlock::StreamInfo(info) = &block {
                        self.stream_info = Some(*info);
                    }
                    self.metadata.push(block);
                    self.consumed += 4 + length;
                    if last {
                        if self.stream_info.is_none() {
                            return Err(FlacError::Format("the stream has no streaminfo block"));
                        }
                        self.stage = Stage::Frames;
                    }
                }
                Stage::Frames => {
                    let stream = self
                        .stream_info
                        .ok_or(FlacError::Format("the stream has no streaminfo block"))?;
                    let input = &self.input[self.consumed..];
                    match self.frames.decode(input, &stream)? {
                        Some(info) => {
                            self.consumed += info.frame_size;
                            self.frame = Some(info);
                            return Ok(self.frame.as_ref());
                        }
                        None => return Ok(None),
                    }
                }
            }
        }
    }

    /// The PCM of the last decoded frame, interleaved by sample then by
    /// channel. The slice is empty before the first frame.
    pub fn samples(&self) -> &[i32] {
        &self.frames.output
    }

    /// The parsed STREAMINFO block, once the metadata section is complete.
    pub const fn stream_info(&self) -> Option<&StreamInfo> {
        self.stream_info.as_ref()
    }

    /// The parsed metadata blocks in file order.
    pub fn metadata(&self) -> &[MetadataBlock] {
        &self.metadata
    }

    /// Frames decoded so far.
    pub const fn frames_decoded(&self) -> u64 {
        self.frames.frames_decoded()
    }

    /// Interchannel samples decoded so far.
    pub const fn samples_decoded(&self) -> u64 {
        self.frames.samples_decoded()
    }

    /// Report a stream that ends before a complete unit ends.
    ///
    /// Call this after the last input byte and after `decode_next` returned
    /// `Ok(None)`. A truncated final frame becomes an error here instead of
    /// waiting for more input.
    pub fn finish(&mut self) -> Result<(), FlacError> {
        if self.stage != Stage::Frames || self.available() != 0 {
            return Err(FlacError::Truncated);
        }
        Ok(())
    }

    /// Discard all input and state, keeping this decoder's allocations.
    pub fn reset(&mut self) {
        self.input.clear();
        self.consumed = 0;
        self.stage = Stage::Marker;
        self.stream_info = None;
        self.metadata.clear();
        self.frames.reset();
        self.frame = None;
    }

    fn available(&self) -> usize {
        self.input.len() - self.consumed
    }
}

impl Default for FlacDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FlacDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlacDecoder")
            .field("stage", &self.stage)
            .field("buffered", &self.available())
            .field("frames", &self.frames_decoded())
            .field("samples", &self.samples_decoded())
            .finish()
    }
}
