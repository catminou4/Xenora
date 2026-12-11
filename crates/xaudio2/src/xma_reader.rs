// SPDX-License-Identifier: GPL-3.0-or-later

//! Incremental packet-chain traversal. Only current packet payloads, a
//! possible lookahead packet and a single bounded frame are retained per
//! stream. Ownership is checked as packets are visited.

use super::{
    XMA_FRAME_LENGTH_BITS, XMA_MAX_INPUT_BYTES, XMA_MAX_STREAMS, XMA_PACKET_BYTES,
    XMA_PACKET_HEADER_BITS, XMA_PACKET_PAYLOAD_BITS, XmaError, XmaFrame, XmaPacketHeader,
    XmaResult, copy_bits, padding_is_zero, read_bits,
};
use std::sync::Arc;

#[derive(Clone)]
struct Packet {
    index: usize,
    header: XmaPacketHeader,
    data: [u8; XMA_PACKET_BYTES],
}

impl Packet {
    fn next_index(&self) -> usize {
        self.index + 1 + usize::from(self.header.skip_packets)
    }

    fn payload(&self) -> &[u8] {
        &self.data[XMA_PACKET_HEADER_BITS / 8..]
    }
}

#[derive(Clone, Default)]
struct Stream {
    packet: Option<Arc<Packet>>,
    lookahead: Option<Arc<Packet>>,
    bit: usize,
    starts: u8,
    frames: u32,
    frame_packet: Option<usize>,
    finished: bool,
}

/// Incrementally reassemble XMA2 frames from a bounded, packet-aligned extent.
///
/// Reads are made only when a stream needs another packet. Each packet has
/// exactly one owner, and start/continuation counts are validated as the
/// stream advances. All streams must be read to completion to establish
/// ownership and padding validity for the whole extent. A read or format
/// error invalidates the reader. Clone a reader before speculative reads if
/// they must be retried.
#[derive(Clone)]
pub struct XmaPacketReader {
    packet_count: usize,
    owners: Vec<u8>,
    streams: Vec<Stream>,
    failed: bool,
}

impl XmaPacketReader {
    /// Validate the external packet extent. Packet ownership memory is allocated
    /// on the first read.
    pub fn new(total_bytes: usize, streams: usize) -> XmaResult<Self> {
        if total_bytes == 0
            || total_bytes > XMA_MAX_INPUT_BYTES
            || !total_bytes.is_multiple_of(XMA_PACKET_BYTES)
            || !(1..=XMA_MAX_STREAMS).contains(&streams)
        {
            return Err(XmaError::InvalidExtent("invalid incremental packet extent"));
        }
        let count = total_bytes / XMA_PACKET_BYTES;
        if count < streams {
            return Err(XmaError::InvalidInterleave("fewer packets than streams"));
        }
        Ok(Self {
            packet_count: count,
            owners: Vec::new(),
            streams: vec![Stream::default(); streams],
            failed: false,
        })
    }

    /// Read the next complete frame of `stream` from the logical byte extent.
    ///
    /// `read` fills one fixed-size packet at the requested byte offset. Returns
    /// `None` when the stream has exhausted all packets and valid padding.
    pub fn next_frame(
        &mut self,
        stream: usize,
        mut read: impl FnMut(usize, &mut [u8]) -> XmaResult<()>,
    ) -> XmaResult<Option<XmaFrame>> {
        if self.failed {
            return Err(XmaError::InvalidExtent("packet reader already failed"));
        }
        if self.owners.is_empty() {
            self.owners.resize(self.packet_count, 0);
        }
        let result = self
            .streams
            .get_mut(stream)
            .ok_or(XmaError::InvalidInterleave("stream index is out of range"))
            .and_then(|state| next_frame(state, stream, &mut self.owners, &mut read));
        let result = result.and_then(|frame| {
            if self.streams.iter().all(|state| state.finished) && self.owners.contains(&0) {
                return Err(XmaError::InvalidInterleave("unowned packet in extent"));
            }
            Ok(frame)
        });
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub(crate) fn current_packet_index(&self, stream: usize) -> Option<usize> {
        self.streams
            .get(stream)?
            .packet
            .as_ref()
            .map(|packet| packet.index)
    }

    pub(crate) fn frame_packet_index(&self, stream: usize) -> Option<usize> {
        self.streams.get(stream)?.frame_packet
    }

    pub(super) fn packet_indices(&self, stream: usize) -> Vec<usize> {
        self.owners
            .iter()
            .enumerate()
            .filter_map(|(index, &owner)| (usize::from(owner) == stream + 1).then_some(index))
            .collect()
    }
}

fn load(
    index: usize,
    stream: usize,
    owners: &mut [u8],
    read: &mut impl FnMut(usize, &mut [u8]) -> XmaResult<()>,
) -> XmaResult<Option<Arc<Packet>>> {
    let Some(owner) = owners.get_mut(index) else {
        return Ok(None);
    };
    if *owner != 0 {
        return Err(XmaError::InvalidInterleave(
            "packet belongs to multiple streams",
        ));
    }
    let mut data = [0; XMA_PACKET_BYTES];
    read(index * XMA_PACKET_BYTES, &mut data)?;
    let header = XmaPacketHeader::parse(&data)?;
    *owner = stream as u8 + 1;
    Ok(Some(Arc::new(Packet {
        index,
        header,
        data,
    })))
}

fn advance(
    state: &mut Stream,
    stream: usize,
    owners: &mut [u8],
    expected_continuation: usize,
    read: &mut impl FnMut(usize, &mut [u8]) -> XmaResult<()>,
) -> XmaResult<bool> {
    let index = if let Some(packet) = &state.packet {
        if state.bit != XMA_PACKET_PAYLOAD_BITS || state.starts != packet.header.frames_beginning {
            return Err(XmaError::InvalidFrames(
                "packet frame-start count disagrees with stream",
            ));
        }
        packet.next_index()
    } else {
        stream
    };
    state.packet = if state.lookahead.is_some() {
        state.lookahead.take()
    } else {
        load(index, stream, owners, read)?
    };
    state.bit = 0;
    state.starts = 0;
    if let Some(packet) = &state.packet {
        if usize::from(packet.header.prev_frame_bits) != expected_continuation {
            return Err(XmaError::InvalidFrames(
                "packet continuation count disagrees with stream",
            ));
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

fn length_prefix(
    state: &mut Stream,
    stream: usize,
    owners: &mut [u8],
    read: &mut impl FnMut(usize, &mut [u8]) -> XmaResult<()>,
) -> XmaResult<usize> {
    let packet = state
        .packet
        .as_ref()
        .ok_or(XmaError::InvalidFrames("missing frame packet"))?;
    let first = XMA_FRAME_LENGTH_BITS.min(XMA_PACKET_PAYLOAD_BITS - state.bit);
    let mut value = read_bits(packet.payload(), state.bit, first) as usize;
    let needed = XMA_FRAME_LENGTH_BITS - first;
    if needed != 0 {
        if state.lookahead.is_none() {
            state.lookahead = load(packet.next_index(), stream, owners, read)?;
        }
        if let Some(next) = &state.lookahead {
            value = (value << needed) | read_bits(next.payload(), 0, needed) as usize;
        } else {
            return Err(XmaError::InvalidFrames("truncated frame prefix"));
        }
    }
    Ok(value)
}

fn finish(state: &mut Stream) -> XmaResult<Option<XmaFrame>> {
    if state.frames == 0 {
        return Err(XmaError::InvalidFrames("stream contains no frames"));
    }
    state.finished = true;
    Ok(None)
}

fn next_frame(
    state: &mut Stream,
    stream: usize,
    owners: &mut [u8],
    read: &mut impl FnMut(usize, &mut [u8]) -> XmaResult<()>,
) -> XmaResult<Option<XmaFrame>> {
    if state.finished {
        return Ok(None);
    }
    // Once this packet's declared starts are exhausted, its unused bits
    // are packet-local padding. Advance to the next packet in the chain;
    // a short zero tail must not be combined with the next packet's prefix.
    loop {
        if (state.packet.is_none() || state.bit == XMA_PACKET_PAYLOAD_BITS)
            && !advance(state, stream, owners, 0, read)?
        {
            return finish(state);
        }
        let packet = state
            .packet
            .as_ref()
            .ok_or(XmaError::InvalidFrames("missing packet"))?;
        if state.starts < packet.header.frames_beginning {
            break;
        }
        if !padding_is_zero(packet.payload(), state.bit, XMA_PACKET_PAYLOAD_BITS) {
            return Err(XmaError::InvalidFrames("nonzero bits after packet frames"));
        }
        state.bit = XMA_PACKET_PAYLOAD_BITS;
    }
    state.frame_packet = state.packet.as_ref().map(|packet| packet.index);
    let length = length_prefix(state, stream, owners, read)?;
    if length < XMA_FRAME_LENGTH_BITS {
        return Err(XmaError::InvalidFrames(
            "frame shorter than its length prefix",
        ));
    }
    state.starts += 1;
    let mut data = vec![0; length.div_ceil(8)];
    let mut consumed = 0;
    while consumed < length {
        if state.bit == XMA_PACKET_PAYLOAD_BITS {
            let continuation = (length - consumed).min(XMA_PACKET_PAYLOAD_BITS);
            if !advance(state, stream, owners, continuation, read)? {
                return Err(XmaError::InvalidFrames("frame exceeds stream packets"));
            }
        }
        let packet = state
            .packet
            .as_ref()
            .ok_or(XmaError::InvalidFrames("missing frame packet"))?;
        let count = (length - consumed).min(XMA_PACKET_PAYLOAD_BITS - state.bit);
        copy_bits(packet.payload(), state.bit, &mut data, consumed, count);
        consumed += count;
        state.bit += count;
    }
    let frame = XmaFrame {
        index: state.frames,
        bit_len: length as u16,
        bytes: data,
    };
    state.frames += 1;
    Ok(Some(frame))
}
