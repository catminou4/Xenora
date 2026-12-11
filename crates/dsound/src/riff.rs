// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded RIFF navigation using little-endian chunk headers and word padding.

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DEPTH: usize = 32;
pub const RIFF: u32 = u32::from_le_bytes(*b"RIFF");
pub const LIST: u32 = u32::from_le_bytes(*b"LIST");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Bounds,
    Malformed,
    Depth,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: u32,
    pub size: u32,
    pub kind: u32,
    pub data: usize,
    pub end: usize,
    pub padded_end: usize,
}

impl Chunk {
    pub fn content_start(self) -> usize {
        self.data
            .saturating_add(usize::from(matches!(self.id, RIFF | LIST)) * 4)
    }
}

pub fn chunk_at(bytes: &[u8], start: usize, limit: usize) -> Result<Chunk, Error> {
    if bytes.len() > MAX_BYTES || limit > bytes.len() || start > limit {
        return Err(Error::Bounds);
    }
    let data = start.checked_add(8).ok_or(Error::Bounds)?;
    let header = bytes
        .get(start..data)
        .filter(|_| data <= limit)
        .ok_or(Error::Malformed)?;
    let id = u32::from_le_bytes(header[..4].try_into().map_err(|_| Error::Malformed)?);
    let size = u32::from_le_bytes(header[4..].try_into().map_err(|_| Error::Malformed)?);
    let end = data.checked_add(size as usize).ok_or(Error::Bounds)?;
    let padded_end = end.checked_add(size as usize & 1).ok_or(Error::Bounds)?;
    if padded_end > limit {
        return Err(Error::Malformed);
    }
    let kind = if matches!(id, RIFF | LIST) {
        if size < 4 {
            return Err(Error::Malformed);
        }
        u32::from_le_bytes(
            bytes[data..data + 4]
                .try_into()
                .map_err(|_| Error::Malformed)?,
        )
    } else {
        0
    };
    Ok(Chunk {
        id,
        size,
        kind,
        data,
        end,
        padded_end,
    })
}

/// Find the next matching sibling within a parent extent. Every skipped
/// sibling is validated, including the pad byte's presence.
pub fn find(
    bytes: &[u8],
    mut start: usize,
    limit: usize,
    id: Option<u32>,
    kind: Option<u32>,
) -> Result<Chunk, Error> {
    if bytes.len() > MAX_BYTES || limit > bytes.len() || start > limit {
        return Err(Error::Bounds);
    }
    while start < limit {
        let chunk = chunk_at(bytes, start, limit)?;
        if id.is_none_or(|id| chunk.id == id) && kind.is_none_or(|kind| chunk.kind == kind) {
            return Ok(chunk);
        }
        start = chunk.padded_end;
    }
    Err(Error::NotFound)
}

/// Validate nested containers with an explicit depth limit.
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    fn children(bytes: &[u8], mut start: usize, limit: usize, depth: usize) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Depth);
        }
        while start < limit {
            let chunk = chunk_at(bytes, start, limit)?;
            if matches!(chunk.id, RIFF | LIST) {
                children(bytes, chunk.content_start(), chunk.end, depth + 1)?;
            }
            start = chunk.padded_end;
        }
        Ok(())
    }
    if bytes.len() > MAX_BYTES {
        return Err(Error::Bounds);
    }
    children(bytes, 0, bytes.len(), 0)
}
