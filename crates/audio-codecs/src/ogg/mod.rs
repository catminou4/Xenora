// SPDX-License-Identifier: GPL-3.0-or-later

//! Ogg transport framing, as RFC 3533 describes it.
//!
//! A physical Ogg stream is a chain of pages. Each page shows a capture
//! pattern (`OggS`), a version byte, a header type byte, a granule position, a
//! logical stream serial number, a page sequence number, a CRC-32 and a table
//! of lacing values. The lacing values split the page body into packet
//! fragments of 1 to 255 bytes: a fragment of 255 bytes means that the packet
//! continues, and a fragment below 255 bytes ends its packet.
//!
//! The reader joins fragments across pages, so a caller sees whole logical
//! packets. It checks the capture pattern, the version, the page CRC, the
//! sequence numbers and the continuation flag. A page that continues a packet
//! with no earlier fragment is rejected: the reader starts at a
//! beginning-of-stream page, so it cannot legitimately join a packet in the
//! middle.
//!
//! RFC 3533 section 4 lets one physical stream carry several logical
//! bitstreams one after another. The reader starts a new logical stream when a
//! beginning-of-stream page with a different serial number follows the
//! end-of-stream page of the current stream. It keeps the page sequence and the
//! partial packet of each logical stream separate. A serial change before the
//! current stream ends, a new beginning-of-stream page with the old serial, and
//! any page after the end of its stream are refused.
//!
//! This module decodes the container only. Codec payloads belong to the
//! modules above it.

use std::collections::VecDeque;

use crate::CodecError;

/// The CRC-32 polynomial of RFC 3533 (`0x04c11db7`), in non-reflected form.
const CRC_POLYNOMIAL: u32 = 0x04c1_1db7;

/// The length of a page header before the lacing table.
const PAGE_HEADER: usize = 27;

/// A granule position of all ones means "no packet ends here".
const GRANULE_NONE: u64 = u64::MAX;

/// Compute the Ogg CRC-32 of a complete page.
///
/// The page CRC field (bytes 22 to 25) is treated as zero, as RFC 3533
/// requires. The polynomial is `x^32 + x^26 + x^23 + x^22 + x^16 + x^12 +
/// x^11 + x^10 + x^8 + x^7 + x^5 + x^4 + x^2 + x + 1`, the CRC is not
/// reflected, the initial value is zero and there is no final inversion.
pub fn page_crc(page: &[u8]) -> u32 {
    let mut crc = 0u32;
    for (index, &byte) in page.iter().enumerate() {
        let byte = if (22..26).contains(&index) { 0 } else { byte };
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ CRC_POLYNOMIAL
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// One whole logical packet, joined across pages.
#[derive(Debug, Clone, Default)]
pub struct Packet {
    /// The packet bytes.
    pub data: Vec<u8>,
    /// The granule position of the page that completed the packet, if the
    /// page declared one.
    pub granule: Option<u64>,
    /// The serial number of the logical stream that carries the packet.
    pub serial: u32,
    /// True for the first packet of a beginning-of-stream page.
    pub bos: bool,
    /// True when the page that completed the packet ended the stream.
    pub eos: bool,
}

/// What one parsed page says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageInfo {
    /// The header type byte: bit 0 continues a packet, bit 1 begins the
    /// stream, bit 2 ends it.
    pub header_type: u8,
    /// The granule position of the page.
    pub granule: u64,
    /// The serial number of the logical stream.
    pub serial: u32,
    /// The page sequence number.
    pub sequence: u32,
    /// The number of lacing values on the page.
    pub segments: u8,
    /// The number of body bytes on the page.
    pub body: usize,
}

/// Read the header of one page without consuming it.
///
/// Returns `Ok(None)` when the input does not hold a whole page yet. The
/// caller can append more bytes and try again.
pub fn page_info(input: &[u8]) -> Result<Option<(PageInfo, usize)>, CodecError> {
    if input.len() < PAGE_HEADER {
        return Ok(None);
    }
    if &input[..4] != b"OggS" {
        return Err(CodecError::Format("the Ogg capture pattern is missing"));
    }
    if input[4] != 0 {
        return Err(CodecError::Format("the Ogg version is not zero"));
    }
    let segments = input[26];
    let table_end = PAGE_HEADER + usize::from(segments);
    if input.len() < table_end {
        return Ok(None);
    }
    let body: usize = input[PAGE_HEADER..table_end]
        .iter()
        .map(|&v| usize::from(v))
        .sum();
    let total = table_end + body;
    if input.len() < total {
        return Ok(None);
    }
    let info = PageInfo {
        header_type: input[5],
        granule: u64::from_le_bytes(input[6..14].try_into().expect("eight bytes")),
        serial: u32::from_le_bytes(input[14..18].try_into().expect("four bytes")),
        sequence: u32::from_le_bytes(input[18..22].try_into().expect("four bytes")),
        segments,
        body,
    };
    Ok(Some((info, total)))
}

/// A streaming reader that turns Ogg pages into whole packets.
///
/// The reader keeps an input buffer, so a caller may push any byte count: a
/// page that arrives in pieces is parsed when its last byte arrives. It
/// accepts chained logical streams: a new beginning-of-stream page with a
/// different serial number starts after the end-of-stream page of the previous
/// stream.
#[derive(Debug, Default)]
pub struct PacketReader {
    input: Vec<u8>,
    partial: Vec<u8>,
    ready: VecDeque<Packet>,
    serial: Option<u32>,
    next_sequence: Option<u32>,
    finished: bool,
}

impl PacketReader {
    /// Make an empty reader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append encoded bytes to the reader.
    pub fn push(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
    }

    /// The serial number of the logical stream, once a page was parsed.
    pub fn serial(&self) -> Option<u32> {
        self.serial
    }

    /// Take the next whole packet.
    ///
    /// Returns `Ok(None)` when the pushed bytes do not hold a whole packet
    /// yet. After the end-of-stream page of the last logical stream is taken,
    /// it keeps looking for a following beginning-of-stream page, so a chained
    /// stream is not mistaken for the end of the input.
    pub fn next_packet(&mut self) -> Result<Option<Packet>, CodecError> {
        loop {
            if let Some(packet) = self.ready.pop_front() {
                return Ok(Some(packet));
            }
            if !self.read_page()? {
                return Ok(None);
            }
        }
    }

    /// True after the end-of-stream page of the last parsed logical stream was
    /// taken and no packet is waiting.
    pub fn is_finished(&self) -> bool {
        self.finished && self.ready.is_empty()
    }

    fn read_page(&mut self) -> Result<bool, CodecError> {
        let Some((info, total)) = page_info(&self.input)? else {
            return Ok(false);
        };
        let page: Vec<u8> = self.input.drain(..total).collect();
        let stored = u32::from_le_bytes(page[22..26].try_into().expect("four bytes"));
        if page_crc(&page) != stored {
            return Err(CodecError::Format("the Ogg page CRC does not match"));
        }
        if info.header_type & !0x07 != 0 {
            return Err(CodecError::Format("an Ogg page uses a reserved header bit"));
        }
        let bos = info.header_type & 0x02 != 0;
        let eos = info.header_type & 0x04 != 0;
        let continued = info.header_type & 0x01 != 0;
        match self.serial {
            None => {
                if !bos {
                    return Err(CodecError::Format(
                        "the first Ogg page is not a beginning-of-stream page",
                    ));
                }
                if continued {
                    return Err(CodecError::Format("the first Ogg page continues a packet"));
                }
                if info.sequence != 0 {
                    return Err(CodecError::Format(
                        "the first Ogg page sequence is not zero",
                    ));
                }
                self.serial = Some(info.serial);
                self.next_sequence = Some(1);
            }
            Some(serial) => {
                if serial != info.serial {
                    if !self.finished {
                        return Err(CodecError::Format(
                            "an Ogg page changes serial number before the current logical stream ends",
                        ));
                    }
                    if !bos {
                        return Err(CodecError::Format(
                            "a chained Ogg logical stream does not begin with a beginning-of-stream page",
                        ));
                    }
                    if continued {
                        return Err(CodecError::Format(
                            "a chained Ogg logical stream begins with a continued page",
                        ));
                    }
                    if info.sequence != 0 {
                        return Err(CodecError::Format(
                            "a chained Ogg logical stream does not start at page sequence zero",
                        ));
                    }
                    // A BOS page after EOS with a new serial starts a new
                    // logical stream. No packet fragment can cross that
                    // boundary.
                    self.partial.clear();
                    self.serial = Some(info.serial);
                    self.next_sequence = Some(1);
                    self.finished = false;
                } else {
                    if self.finished {
                        return Err(CodecError::Format(
                            "an Ogg page follows the end of its logical stream",
                        ));
                    }
                    if bos {
                        return Err(CodecError::Format(
                            "an Ogg page begins a logical stream inside another logical stream",
                        ));
                    }
                    match self.next_sequence {
                        Some(expected) if expected != info.sequence => {
                            return Err(CodecError::Format("the Ogg page sequence jumps"));
                        }
                        _ => {}
                    }
                    self.next_sequence = Some(info.sequence.wrapping_add(1));
                }
            }
        }

        let table_end = PAGE_HEADER + usize::from(info.segments);
        let lacing: Vec<u8> = page[PAGE_HEADER..table_end].to_vec();
        let body = &page[table_end..];
        let mut offset = 0usize;
        if continued && self.partial.is_empty() {
            return Err(CodecError::Format(
                "a continued Ogg page has no packet to continue",
            ));
        }
        if !continued && !self.partial.is_empty() {
            return Err(CodecError::Format(
                "an Ogg page continues a packet but does not say so",
            ));
        }
        let mut completed = 0usize;
        for &lace in &lacing {
            let end = offset + usize::from(lace);
            let piece = &body[offset..end];
            offset = end;
            self.partial.extend_from_slice(piece);
            if lace < 255 {
                let data = std::mem::take(&mut self.partial);
                let packet_bos = bos && completed == 0;
                self.ready.push_back(Packet {
                    data,
                    granule: None,
                    serial: info.serial,
                    bos: packet_bos,
                    eos: false,
                });
                completed += 1;
            }
        }
        if eos {
            if !self.partial.is_empty() {
                return Err(CodecError::Format(
                    "the end-of-stream page ends inside a packet",
                ));
            }
            if completed == 0 {
                return Err(CodecError::Format(
                    "the end-of-stream page completes no packet",
                ));
            }
            self.finished = true;
        }
        if completed > 0
            && let Some(packet) = self.ready.back_mut()
        {
            packet.granule = (info.granule != GRANULE_NONE).then_some(info.granule);
            packet.eos = eos;
        }
        Ok(true)
    }
}
