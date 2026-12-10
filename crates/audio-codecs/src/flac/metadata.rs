// SPDX-License-Identifier: GPL-3.0-or-later

//! File-level metadata blocks of RFC 9639, section 8.

use crate::flac::FlacError;

/// The mandatory `streaminfo` block, section 8.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    /// Minimum block size in interchannel samples, excluding the last block.
    pub min_block_size: u16,
    /// Maximum block size in interchannel samples.
    pub max_block_size: u16,
    /// Minimum frame size in bytes, or zero when unknown.
    pub min_frame_size: u32,
    /// Maximum frame size in bytes, or zero when unknown.
    pub max_frame_size: u32,
    /// Sample rate in hertz. Zero is allowed for non-audio data.
    pub sample_rate: u32,
    /// Number of channels, one to eight.
    pub channels: u8,
    /// Bits per sample, four to thirty-two.
    pub bits_per_sample: u8,
    /// Total interchannel samples, or zero when unknown.
    pub total_samples: u64,
    /// MD5 checksum of the unencoded audio, or all zeros when unknown.
    pub md5: [u8; 16],
}

impl StreamInfo {
    fn parse(data: &[u8]) -> Result<Self, FlacError> {
        if data.len() != 34 {
            return Err(FlacError::Format(
                "a streaminfo block must be exactly 34 bytes",
            ));
        }
        let min_block_size = u16::from_be_bytes([data[0], data[1]]);
        let max_block_size = u16::from_be_bytes([data[2], data[3]]);
        let min_frame_size = u32::from_be_bytes([0, data[4], data[5], data[6]]);
        let max_frame_size = u32::from_be_bytes([0, data[7], data[8], data[9]]);
        let packed = u64::from_be_bytes([
            data[10], data[11], data[12], data[13], data[14], data[15], data[16], data[17],
        ]);
        let sample_rate = (packed >> 44) as u32;
        let channels = ((packed >> 41) & 0x7) as u8 + 1;
        let bits_per_sample = ((packed >> 36) & 0x1F) as u8 + 1;
        let total_samples = packed & 0xF_FFFF_FFFF;
        let mut md5 = [0u8; 16];
        md5.copy_from_slice(&data[18..34]);
        if !(16..=65_535).contains(&min_block_size) {
            return Err(FlacError::Format(
                "the streaminfo minimum block size is outside 16..=65535",
            ));
        }
        if max_block_size < 16 || max_block_size < min_block_size {
            return Err(FlacError::Format(
                "the streaminfo maximum block size is invalid",
            ));
        }
        if !(4..=32).contains(&bits_per_sample) {
            return Err(FlacError::Format(
                "the streaminfo bit depth is outside 4..=32",
            ));
        }
        Ok(Self {
            min_block_size,
            max_block_size,
            min_frame_size,
            max_frame_size,
            sample_rate,
            channels,
            bits_per_sample,
            total_samples,
            md5,
        })
    }
}

/// One 18-byte seek point, section 8.5.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeekPoint {
    /// Number of the first sample in the target frame.
    pub sample_number: u64,
    /// Byte offset of the target frame header from the first frame.
    pub byte_offset: u64,
    /// Samples in the target frame.
    pub frame_samples: u16,
}

/// A `vorbis_comment` block, section 8.6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VorbisComment {
    /// Vendor string.
    pub vendor: String,
    /// Comment fields in file order, each `NAME=value`.
    pub fields: Vec<String>,
}

/// A `cuesheet` block, section 8.7.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSheet {
    /// Media catalog number, up to 128 printable ASCII characters.
    pub catalog: String,
    /// Lead-in samples of a CD-DA cuesheet.
    pub lead_in: u64,
    /// Whether the cuesheet describes CD-DA audio.
    pub is_cd: bool,
    /// Tracks, including the lead-out track.
    pub tracks: Vec<CueTrack>,
}

/// One cuesheet track, section 8.7.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    /// Offset of the first index point in samples.
    pub offset: u64,
    /// Track number.
    pub number: u8,
    /// International Standard Recording Code, or an empty string.
    pub isrc: String,
    /// Whether the track holds audio.
    pub is_audio: bool,
    /// Whether pre-emphasis was applied.
    pub pre_emphasis: bool,
    /// Index points of the track.
    pub indices: Vec<CueIndex>,
}

/// One cuesheet track index point, section 8.7.1.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueIndex {
    /// Offset in samples relative to the start of the stream.
    pub offset: u64,
    /// Index point number.
    pub number: u8,
}

/// A `picture` block, section 8.8.
///
/// The image payload is validated for length but not retained, so a decoder
/// does not hold a copy of the artwork.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// Picture type code from the ID3v2 attached-picture frame.
    pub picture_type: u32,
    /// Media type.
    pub mime: String,
    /// UTF-8 description.
    pub description: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Colour depth in bits per pixel.
    pub depth: u32,
    /// Number of colours for indexed images.
    pub colors: u32,
    /// Length of the image payload in bytes.
    pub data_length: u32,
}

/// A parsed metadata block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataBlock {
    /// The mandatory stream description.
    StreamInfo(StreamInfo),
    /// A padding block of the given byte length.
    Padding {
        /// Padding bytes in the block.
        length: usize,
    },
    /// An application block with its registered identifier.
    Application {
        /// Four-byte application identifier.
        id: [u8; 4],
        /// Application payload.
        data: Vec<u8>,
    },
    /// A seek table.
    SeekTable(Vec<SeekPoint>),
    /// A Vorbis comment block.
    VorbisComment(VorbisComment),
    /// A cuesheet.
    CueSheet(CueSheet),
    /// A picture block without the image payload.
    Picture(Picture),
    /// A reserved block type, retained as its type and length only.
    Unknown {
        /// Block type from 7 to 126.
        kind: u8,
        /// Payload length in bytes.
        length: usize,
    },
}

/// Parse one metadata block payload of the given block type.
pub(crate) fn parse(kind: u8, data: &[u8]) -> Result<MetadataBlock, FlacError> {
    match kind {
        0 => Ok(MetadataBlock::StreamInfo(StreamInfo::parse(data)?)),
        1 => {
            if data.iter().any(|byte| *byte != 0) {
                return Err(FlacError::Format(
                    "a padding block contains a non-zero byte",
                ));
            }
            Ok(MetadataBlock::Padding { length: data.len() })
        }
        2 => {
            let mut cursor = Cursor::new(data);
            let id = cursor.take(4)?;
            let id = [id[0], id[1], id[2], id[3]];
            let remaining = cursor.remaining();
            let data = cursor.take(remaining)?.to_vec();
            Ok(MetadataBlock::Application { id, data })
        }
        3 => Ok(MetadataBlock::SeekTable(parse_seek_table(data)?)),
        4 => Ok(MetadataBlock::VorbisComment(parse_vorbis_comment(data)?)),
        5 => Ok(MetadataBlock::CueSheet(parse_cue_sheet(data)?)),
        6 => Ok(MetadataBlock::Picture(parse_picture(data)?)),
        127 => Err(FlacError::Format("metadata block type 127 is forbidden")),
        _ => Ok(MetadataBlock::Unknown {
            kind,
            length: data.len(),
        }),
    }
}

fn parse_seek_table(data: &[u8]) -> Result<Vec<SeekPoint>, FlacError> {
    if !data.len().is_multiple_of(18) {
        return Err(FlacError::Format(
            "a seek table must be a whole number of 18-byte points",
        ));
    }
    let mut points = Vec::with_capacity(data.len() / 18);
    let mut previous = 0u64;
    let mut placeholder = false;
    let (chunks, _) = data.as_chunks::<18>();
    for chunk in chunks {
        let point = SeekPoint {
            sample_number: u64::from_be_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]),
            byte_offset: u64::from_be_bytes([
                chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14],
                chunk[15],
            ]),
            frame_samples: u16::from_be_bytes([chunk[16], chunk[17]]),
        };
        if point.sample_number == u64::MAX {
            placeholder = true;
        } else {
            if placeholder {
                return Err(FlacError::Format(
                    "a seek point follows an unused placeholder point",
                ));
            }
            if !points.is_empty() && point.sample_number <= previous {
                return Err(FlacError::Format(
                    "seek points are not in strictly increasing order",
                ));
            }
            previous = point.sample_number;
        }
        points.push(point);
    }
    Ok(points)
}

fn parse_vorbis_comment(data: &[u8]) -> Result<VorbisComment, FlacError> {
    let mut cursor = Cursor::new(data);
    let vendor = read_utf8(&mut cursor)?;
    let count = cursor.u32()?;
    if count as usize > cursor.remaining() / 4 {
        return Err(FlacError::Format(
            "the Vorbis comment count exceeds the block",
        ));
    }
    let mut fields = Vec::with_capacity(count as usize);
    for _ in 0..count {
        fields.push(read_utf8(&mut cursor)?);
    }
    if cursor.remaining() != 0 {
        return Err(FlacError::Format(
            "a Vorbis comment block has trailing bytes",
        ));
    }
    Ok(VorbisComment { vendor, fields })
}

fn read_utf8_be(cursor: &mut Cursor<'_>) -> Result<String, FlacError> {
    let length = cursor.u32_be()? as usize;
    let raw = cursor.take(length)?;
    let text = std::str::from_utf8(raw)
        .map_err(|_| FlacError::Format("a picture text field is not UTF-8"))?;
    Ok(text.to_string())
}

fn read_utf8(cursor: &mut Cursor<'_>) -> Result<String, FlacError> {
    let length = cursor.u32()? as usize;
    let raw = cursor.take(length)?;
    let text = std::str::from_utf8(raw)
        .map_err(|_| FlacError::Format("a Vorbis comment field is not UTF-8"))?;
    Ok(text.to_string())
}

fn parse_cue_sheet(data: &[u8]) -> Result<CueSheet, FlacError> {
    let mut cursor = Cursor::new(data);
    let raw_catalog = cursor.take(128)?;
    let end = raw_catalog
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(raw_catalog.len());
    if raw_catalog[end..].iter().any(|byte| *byte != 0) {
        return Err(FlacError::Format(
            "the cuesheet catalog number has a non-zero byte after padding",
        ));
    }
    let catalog = ascii_text(&raw_catalog[..end])?;
    let lead_in = cursor.u64()?;
    let flags = cursor.u8()?;
    let is_cd = flags & 0x80 != 0;
    if flags & 0x7F != 0 {
        return Err(FlacError::Format("the cuesheet reserved bits are set"));
    }
    let reserved = cursor.take(258)?;
    if reserved.iter().any(|byte| *byte != 0) {
        return Err(FlacError::Format("the cuesheet reserved bytes are set"));
    }
    let track_count = cursor.u8()?;
    if track_count == 0 {
        return Err(FlacError::Format("a cuesheet needs at least one track"));
    }
    let mut tracks = Vec::with_capacity(usize::from(track_count));
    for _ in 0..track_count {
        let offset = cursor.u64()?;
        let number = cursor.u8()?;
        if number == 0 {
            return Err(FlacError::Format("a cuesheet track number is zero"));
        }
        let isrc_raw = cursor.take(12)?;
        let isrc_end = isrc_raw
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(isrc_raw.len());
        if isrc_raw[isrc_end..].iter().any(|byte| *byte != 0) {
            return Err(FlacError::Format("the cuesheet ISRC padding is not zero"));
        }
        let isrc = ascii_text(&isrc_raw[..isrc_end])?;
        let track_flags = cursor.u8()?;
        let is_audio = track_flags & 0x80 == 0;
        let pre_emphasis = track_flags & 0x40 != 0;
        if track_flags & 0x3F != 0 {
            return Err(FlacError::Format("a cuesheet track reserved bit is set"));
        }
        let reserved = cursor.take(13)?;
        if reserved.iter().any(|byte| *byte != 0) {
            return Err(FlacError::Format("a cuesheet track reserved byte is set"));
        }
        let index_count = cursor.u8()?;
        let mut indices = Vec::with_capacity(usize::from(index_count));
        for _ in 0..index_count {
            let offset = cursor.u64()?;
            let number = cursor.u8()?;
            let reserved = cursor.take(3)?;
            if reserved.iter().any(|byte| *byte != 0) {
                return Err(FlacError::Format("a cuesheet index reserved byte is set"));
            }
            indices.push(CueIndex { offset, number });
        }
        tracks.push(CueTrack {
            offset,
            number,
            isrc,
            is_audio,
            pre_emphasis,
            indices,
        });
    }
    if cursor.remaining() != 0 {
        return Err(FlacError::Format("a cuesheet has trailing bytes"));
    }
    if tracks.last().is_some_and(|track| !track.indices.is_empty()) {
        return Err(FlacError::Format("the lead-out track has index points"));
    }
    if tracks[..tracks.len() - 1]
        .iter()
        .any(|track| track.indices.is_empty())
    {
        return Err(FlacError::Format("a cuesheet track has no index point"));
    }
    Ok(CueSheet {
        catalog,
        lead_in,
        is_cd,
        tracks,
    })
}

fn parse_picture(data: &[u8]) -> Result<Picture, FlacError> {
    let mut cursor = Cursor::new(data);
    let picture_type = cursor.u32_be()?;
    let mime = read_utf8_be(&mut cursor)?;
    let description = read_utf8_be(&mut cursor)?;
    let width = cursor.u32_be()?;
    let height = cursor.u32_be()?;
    let depth = cursor.u32_be()?;
    let colors = cursor.u32_be()?;
    let data_length = cursor.u32_be()?;
    if cursor.take(data_length as usize)?.len() != data_length as usize {
        return Err(FlacError::Format("the picture payload is short"));
    }
    if cursor.remaining() != 0 {
        return Err(FlacError::Format("a picture block has trailing bytes"));
    }
    Ok(Picture {
        picture_type,
        mime,
        description,
        width,
        height,
        depth,
        colors,
        data_length,
    })
}

/// Accept printable ASCII plus spaces, as the cuesheet fields require.
fn ascii_text(raw: &[u8]) -> Result<String, FlacError> {
    if raw.iter().any(|byte| !(0x20..=0x7E).contains(byte)) {
        return Err(FlacError::Format(
            "a cuesheet text field is not printable ASCII",
        ));
    }
    Ok(String::from_utf8_lossy(raw).into_owned())
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len() - self.at
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], FlacError> {
        let slice = self
            .data
            .get(self.at..self.at + count)
            .ok_or(FlacError::Format("the metadata block is incomplete"))?;
        self.at += count;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, FlacError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, FlacError> {
        let raw = self.take(4)?;
        Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
    }

    fn u32_be(&mut self) -> Result<u32, FlacError> {
        let raw = self.take(4)?;
        Ok(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
    }

    fn u64(&mut self) -> Result<u64, FlacError> {
        let raw = self.take(8)?;
        Ok(u64::from_be_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]))
    }
}
