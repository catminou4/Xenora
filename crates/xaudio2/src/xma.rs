// SPDX-License-Identifier: GPL-3.0-or-later

//! XMA2 packet and frame restructuring foundation.
//!
//! XMA2 stores WMA Pro compressed frames inside fixed 2,048-byte packets. Each
//! packet carries a 32-bit big-endian bitstream header describing the number of
//! frames beginning in the packet, the number of leading payload bits belonging
//! to a frame continued from the previous packet, and how many file-order
//! packets to skip before the next packet of the same stream. Frames are
//! bit-packed most-significant-bit first, can span packet boundaries, and begin
//! with a 15-bit length prefix counted in bits including the prefix itself.
//!
//! This module restructures packets into exact frame bitstreams. It performs
//! no audio decoding itself: the WMA Pro bitstream inside each frame is opaque
//! here and can be passed to `crate::xma_decoder::XmaDecoder`. The
//! format facts are an original implementation informed by the public
//! reverse-engineered reading in FFmpeg's LGPL `wmaprodec.c`; no code was
//! copied. Correctness evidence is synthetic spec-conformant streams built by
//! the test encoder in this crate, not Xbox encoder output.

use std::fmt;

#[path = "xma_reader.rs"]
mod reader;
pub use reader::XmaPacketReader;

/// Bytes in one XMA2 packet.
pub const XMA_PACKET_BYTES: usize = 2048;
/// Bits in the packet header.
pub const XMA_PACKET_HEADER_BITS: usize = 32;
/// Payload bits in one packet after the header.
pub const XMA_PACKET_PAYLOAD_BITS: usize = (XMA_PACKET_BYTES * 8) - XMA_PACKET_HEADER_BITS;
/// Width of the frame length prefix and the continuation bit count.
pub const XMA_FRAME_LENGTH_BITS: usize = 15;
/// Maximum streams in one XMA2 data extent.
pub const XMA_MAX_STREAMS: usize = 8;
/// Maximum bytes accepted as one XMA2 data extent.
pub const XMA_MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum bits in one frame, inherent in the 15-bit length prefix.
pub const XMA_MAX_FRAME_BITS: usize = (1 << XMA_FRAME_LENGTH_BITS) - 1;

/// Errors reported by XMA2 restructuring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum XmaError {
    /// The input extent is malformed before packet parsing begins.
    InvalidExtent(&'static str),
    /// A packet header is malformed or inconsistent with the bitstream.
    InvalidPacket(&'static str),
    /// The stream interleave chains are inconsistent.
    InvalidInterleave(&'static str),
    /// The frame bitstream is malformed or inconsistent with the headers.
    InvalidFrames(&'static str),
}

impl fmt::Display for XmaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExtent(reason) => write!(f, "invalid XMA2 extent: {reason}"),
            Self::InvalidPacket(reason) => write!(f, "invalid XMA2 packet: {reason}"),
            Self::InvalidInterleave(reason) => {
                write!(f, "invalid XMA2 stream interleave: {reason}")
            }
            Self::InvalidFrames(reason) => write!(f, "invalid XMA2 frame bitstream: {reason}"),
        }
    }
}

impl std::error::Error for XmaError {}

/// Result type used by this module.
pub type XmaResult<T> = std::result::Result<T, XmaError>;

/// One parsed XMA2 packet header. All fields are validated for width only;
/// structural consistency is validated against the whole extent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XmaPacketHeader {
    /// Number of frames whose first bit lies in this packet.
    pub frames_beginning: u8,
    /// Number of leading payload bits belonging to a frame continued from the
    /// previous packet of the same stream.
    pub prev_frame_bits: u16,
    /// File-order packets to skip before the next packet of the same stream.
    pub skip_packets: u8,
}

impl XmaPacketHeader {
    /// Parses the first 32 bits of one packet, most-significant-bit first.
    /// The three reserved bits between the continuation count and the skip
    /// count must be zero because no public evidence assigns them meaning.
    pub fn parse(packet: &[u8]) -> XmaResult<Self> {
        if packet.len() < XMA_PACKET_BYTES {
            return Err(XmaError::InvalidPacket(
                "packet is shorter than 2,048 bytes",
            ));
        }
        let first = packet[0];
        let second = packet[1];
        let third = packet[2];
        let reserved = third & 0x07;
        if reserved != 0 {
            return Err(XmaError::InvalidPacket("reserved header bits are nonzero"));
        }
        Ok(Self {
            frames_beginning: first >> 2,
            prev_frame_bits: (u16::from(first & 0x03) << 13)
                | (u16::from(second) << 5)
                | (u16::from(third) >> 3),
            skip_packets: packet[3],
        })
    }

    /// Serializes the header into its four big-endian bitstream bytes. This is
    /// used by the spec-conformant synthetic test encoder.
    pub fn encode(self) -> [u8; 4] {
        let mut out = [0u8; 4];
        out[0] = (self.frames_beginning << 2) | ((self.prev_frame_bits >> 13) as u8);
        out[1] = (self.prev_frame_bits >> 5) as u8;
        out[2] = ((self.prev_frame_bits as u8) << 3) & 0xf8;
        out[3] = self.skip_packets;
        out
    }
}

/// One restructured frame bitstream. Bits are packed most-significant-bit
/// first exactly as they appear in the continuous stream, beginning with the
/// 15-bit length prefix. `bit_len` counts the prefix; trailing bits in the
/// final byte are zero because they lie outside the frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XmaFrame {
    /// Zero-based frame index within its stream.
    pub index: u32,
    /// Total frame bits including the 15-bit length prefix.
    pub bit_len: u16,
    /// Bit-packed frame bytes, ceiling(bit_len / 8) long.
    pub bytes: Vec<u8>,
}

impl XmaFrame {
    /// Reads the declared length prefix back from the frame bytes.
    pub fn declared_bit_len(&self) -> u16 {
        debug_assert!(self.bytes.len() >= 2);
        ((u16::from(self.bytes[0]) << 7) | (u16::from(self.bytes[1]) >> 1)) & 0x7fff
    }
}

/// One fully restructured mono or stereo XMA stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XmaStream {
    /// Zero-based stream index in the extent.
    pub stream: usize,
    /// File-order packet indexes owned by this stream, in chain order.
    pub packets: Vec<usize>,
    /// Frames reassembled from the continuous payload bitstream.
    pub frames: Vec<XmaFrame>,
}

/// Reads `count` bits at `bit_pos` from a most-significant-bit-first byte
/// slice and returns them right-aligned in a u32. The caller guarantees
/// count <= 32 and the range is in bounds.
fn read_bits(bytes: &[u8], bit_pos: usize, count: usize) -> u32 {
    debug_assert!(count <= 32);
    let mut value = 0u32;
    for offset in 0..count {
        let bit = bit_pos + offset;
        let byte = bytes[bit / 8];
        let set = (byte >> (7 - (bit % 8))) & 1;
        value = (value << 1) | u32::from(set);
    }
    value
}

/// Copy an exact bit range into initially zeroed output (both MSB-first).
/// All ranges are checked against packet and declared frame lengths by the caller.
fn copy_bits(source: &[u8], source_bit: usize, target: &mut [u8], target_bit: usize, count: usize) {
    for n in 0..count {
        let bit = read_bits(source, source_bit + n, 1) as u8;
        let index = target_bit + n;
        target[index / 8] |= bit << (7 - index % 8);
    }
}

/// Returns whether every bit in `[start, end)` is zero, scanning whole bytes
/// directly instead of bit by bit.
fn bits_all_zero(bytes: &[u8], start: usize, end: usize) -> bool {
    if start >= end {
        return true;
    }
    for bit in start..end {
        let byte = bytes[bit / 8];
        if (byte >> (7 - (bit % 8))) & 1 != 0 {
            return false;
        }
    }
    true
}

/// Faster whole-byte zero scan used for long padding runs: validates the
/// partial edge bytes bit-exactly and the interior bytes directly.
fn padding_is_zero(bytes: &[u8], start: usize, end: usize) -> bool {
    if start >= end {
        return true;
    }
    let first_byte = start / 8;
    let last_bit = end - 1;
    let last_byte = last_bit / 8;
    if first_byte == last_byte {
        return bits_all_zero(bytes, start, end);
    }
    if !bits_all_zero(bytes, start, (first_byte + 1) * 8) {
        return false;
    }
    if bytes[first_byte + 1..last_byte]
        .iter()
        .any(|&byte| byte != 0)
    {
        return false;
    }
    bits_all_zero(bytes, last_byte * 8, end)
}

/// Fully restructured XMA2 data extent.
pub struct Xma2Data {
    streams: Vec<XmaStream>,
}

impl Xma2Data {
    /// Parses and validates one XMA2 data extent with `num_streams` streams.
    ///
    /// The extent must be a nonempty multiple of 2,048 bytes, consistent with
    /// the block-multiple contract already validated for XMA2WAVEFORMATEX
    /// headers. Every packet header is cross-validated against the actual
    /// frame bitstream: continuation bit counts, per-packet frame-start counts
    /// and interleave chains must all agree before any frame is exposed.
    pub fn parse(data: &[u8], num_streams: usize) -> XmaResult<Self> {
        let mut reader = XmaPacketReader::new(data.len(), num_streams)?;
        let mut streams = Vec::with_capacity(num_streams);
        for stream in 0..num_streams {
            let mut frames = Vec::new();
            while let Some(frame) = reader.next_frame(stream, |offset, out| {
                let bytes = data
                    .get(offset..offset + out.len())
                    .ok_or(XmaError::InvalidExtent("packet outside data extent"))?;
                out.copy_from_slice(bytes);
                Ok(())
            })? {
                frames.push(frame);
            }
            streams.push(XmaStream {
                stream,
                packets: reader.packet_indices(stream),
                frames,
            });
        }
        Ok(Self { streams })
    }

    /// Returns the restructured streams in stream order.
    pub fn streams(&self) -> &[XmaStream] {
        &self.streams
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_header_round_trips_its_bit_layout() {
        let header = XmaPacketHeader {
            frames_beginning: 0x29,
            prev_frame_bits: 0x5341 & 0x7fff,
            skip_packets: 0xa5,
        };
        assert_eq!(
            XmaPacketHeader::parse(&{
                let mut packet = [0u8; XMA_PACKET_BYTES];
                packet[..4].copy_from_slice(&header.encode());
                packet
            })
            .unwrap(),
            header
        );
    }

    #[test]
    fn reserved_header_bits_are_rejected() {
        let mut packet = [0u8; XMA_PACKET_BYTES];
        packet[2] = 0x01;
        assert!(matches!(
            XmaPacketHeader::parse(&packet),
            Err(XmaError::InvalidPacket(_))
        ));
    }

    #[test]
    fn bit_io_is_most_significant_first() {
        let bytes = [0b1011_0011, 0b0100_0001];
        assert_eq!(read_bits(&bytes, 0, 1), 1);
        assert_eq!(read_bits(&bytes, 1, 3), 0b011);
        assert_eq!(read_bits(&bytes, 4, 8), 0b0011_0100);
        let mut first = [0; 2];
        copy_bits(&bytes, 0, &mut first, 0, 15);
        assert_eq!(first, [0b1011_0011, 0b0100_0000]);
        let mut second = [0; 1];
        copy_bits(&bytes, 3, &mut second, 0, 5);
        assert_eq!(second, [0b10011 << 3]);
    }
}
