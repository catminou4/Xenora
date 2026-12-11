// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded Microsoft Cabinet (`MS-CAB`) archive parser and extractor.
//!
//! The parser validates fixed structure, bounds, names, folder/file ordering
//! and CFDATA checksums. Extraction supports uncompressed folders and MSZIP.
//! LZX and unknown compression types fail explicitly.

use crate::{CompressError, Result, crc32, mszip};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CabFile {
    pub name: String,
    pub size: u32,
    pub folder_index: u16,
    pub folder_offset: u32,
    pub attributes: u16,
}

#[derive(Clone, Debug)]
struct Folder {
    data_offset: usize,
    blocks: u16,
    compression: u16,
}

#[derive(Clone, Debug)]
pub struct Cabinet {
    pub files: Vec<CabFile>,
    pub cabinet_size: u32,
    pub folder_count: u16,
    pub file_count: u16,
    pub set_id: u16,
    pub cabinet_index: u16,
    pub has_reserved: bool,
    folders: Vec<Folder>,
    data: Vec<u8>,
}

fn u16le(input: &[u8], pos: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        input
            .get(pos..pos + 2)
            .ok_or(CompressError::Truncated)?
            .try_into()
            .unwrap(),
    ))
}
fn u32le(input: &[u8], pos: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        input
            .get(pos..pos + 4)
            .ok_or(CompressError::Truncated)?
            .try_into()
            .unwrap(),
    ))
}

pub fn parse(input: &[u8]) -> Result<Cabinet> {
    if input.len() > crate::MAX_INPUT {
        return Err(CompressError::InputTooLarge);
    }
    if input.len() < 36 || &input[..4] != b"MSCF" {
        return Err(CompressError::Corrupt);
    }
    let cabinet_size = u32le(input, 8)? as usize;
    if cabinet_size != input.len() {
        return Err(CompressError::Corrupt);
    }
    let files_offset = u32le(input, 16)? as usize;
    let folder_count = usize::from(u16le(input, 26)?);
    let file_count = usize::from(u16le(input, 28)?);
    let flags = u16le(input, 30)?;
    if folder_count == 0 || folder_count > 64 || file_count > 1024 {
        return Err(CompressError::Corrupt);
    }
    let mut header_size = 36usize;
    if flags & 0x0004 != 0 {
        if input.len() < 42 {
            return Err(CompressError::Truncated);
        }
        let reserved_header = usize::from(u16le(input, 36)?);
        header_size = 42usize
            .checked_add(reserved_header)
            .ok_or(CompressError::Corrupt)?;
        // Per-folder and per-data reserved bytes are not supported by the
        // bounded extractor because their layout shifts every later record.
        if input[38] != 0 || input[39] != 0 {
            return Err(CompressError::Unsupported);
        }
    }
    let folders_end = header_size
        .checked_add(folder_count.checked_mul(8).ok_or(CompressError::Corrupt)?)
        .ok_or(CompressError::Corrupt)?;
    if folders_end > input.len() || files_offset < folders_end {
        return Err(CompressError::Corrupt);
    }
    let mut folders = Vec::with_capacity(folder_count);
    for index in 0..folder_count {
        let pos = header_size + index * 8;
        folders.push(Folder {
            data_offset: u32le(input, pos)? as usize,
            blocks: u16le(input, pos + 4)?,
            compression: u16le(input, pos + 6)?,
        });
    }
    let mut files = Vec::with_capacity(file_count);
    let mut pos = files_offset;
    for _ in 0..file_count {
        if pos.checked_add(16).ok_or(CompressError::Corrupt)? > input.len() {
            return Err(CompressError::Truncated);
        }
        let size = u32le(input, pos)?;
        let folder_offset = u32le(input, pos + 4)?;
        let folder_index = u16le(input, pos + 8)?;
        let attributes = u16le(input, pos + 14)?;
        let name_start = pos + 16;
        let name_end = input[name_start..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| name_start + n)
            .ok_or(CompressError::Truncated)?;
        if name_end == name_start || name_end - name_start > 255 {
            return Err(CompressError::Corrupt);
        }
        let name_bytes = &input[name_start..name_end];
        if name_bytes.iter().any(|&b| b < 0x20 || b == 0x7f) {
            return Err(CompressError::Corrupt);
        }
        let name = String::from_utf8(name_bytes.to_vec()).map_err(|_| CompressError::Corrupt)?;
        if usize::from(folder_index) >= folder_count {
            return Err(CompressError::Corrupt);
        }
        files.push(CabFile {
            name,
            size,
            folder_index,
            folder_offset,
            attributes,
        });
        pos = name_end + 1;
    }
    for folder in &folders {
        if folder.data_offset < pos || folder.data_offset >= input.len() {
            return Err(CompressError::Corrupt);
        }
    }
    // Validate every CFDATA block and checksum before exposing the archive.
    for folder in &folders {
        let mut pos = folder.data_offset;
        for _ in 0..folder.blocks {
            let checksum = u32le(input, pos)?;
            let compressed = usize::from(u16le(input, pos + 4)?);
            let uncompressed = usize::from(u16le(input, pos + 6)?);
            pos += 8;
            let bytes = input
                .get(pos..pos.checked_add(compressed).ok_or(CompressError::Corrupt)?)
                .ok_or(CompressError::Truncated)?;
            if checksum != 0 {
                let actual =
                    crc32::cfdata_block_checksum(compressed as u16, uncompressed as u16, bytes);
                if actual != checksum {
                    return Err(CompressError::CrcMismatch);
                }
            }
            if uncompressed > 32 * 1024 * 1024 || compressed > input.len() {
                return Err(CompressError::Corrupt);
            }
            pos += compressed;
        }
    }
    Ok(Cabinet {
        files,
        cabinet_size: cabinet_size as u32,
        folder_count: folder_count as u16,
        file_count: file_count as u16,
        set_id: u16le(input, 32)?,
        cabinet_index: u16le(input, 34)?,
        has_reserved: flags & 0x0004 != 0,
        folders,
        data: input.to_vec(),
    })
}

impl Cabinet {
    pub fn extract(&self, name: &str) -> Result<Vec<u8>> {
        let file = self
            .files
            .iter()
            .find(|f| f.name == name)
            .ok_or(CompressError::Corrupt)?;
        let folder = self
            .folders
            .get(usize::from(file.folder_index))
            .ok_or(CompressError::Corrupt)?;
        let mut pos = folder.data_offset;
        let mut plain = Vec::new();
        let compression = folder.compression & 0x000f;
        for _ in 0..folder.blocks {
            let compressed = usize::from(u16le(&self.data, pos + 4)?);
            let uncompressed = usize::from(u16le(&self.data, pos + 6)?);
            pos += 8;
            let bytes = self
                .data
                .get(pos..pos + compressed)
                .ok_or(CompressError::Truncated)?;
            pos += compressed;
            match compression {
                0 => {
                    if compressed != uncompressed {
                        return Err(CompressError::Corrupt);
                    }
                    plain.extend_from_slice(bytes);
                }
                1 => {
                    let decoded = mszip::decompress(bytes, uncompressed, &plain)?;
                    if decoded.len() != uncompressed {
                        return Err(CompressError::Corrupt);
                    }
                    plain.extend_from_slice(&decoded);
                }
                2 => return Err(CompressError::Unsupported), // LZX deliberately refused
                _ => return Err(CompressError::Corrupt),
            }
        }
        let start = usize::try_from(file.folder_offset).map_err(|_| CompressError::Corrupt)?;
        let end = start
            .checked_add(file.size as usize)
            .ok_or(CompressError::Corrupt)?;
        let bytes = plain.get(start..end).ok_or(CompressError::Corrupt)?;
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn rejects_truncated_header() {
        assert!(parse(b"MSCF").is_err());
    }
}
