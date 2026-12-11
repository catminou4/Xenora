// SPDX-License-Identifier: GPL-3.0-or-later

//! The MSF 7.0 container: super block validation, stream directory
//! reconstruction and bounded stream reading. The layout follows the public
//! Microsoft and LLVM documentation of the PDB file format.

use crate::Error;

/// The super block magic of MSF 7.0, including its terminator bytes.
pub const MAGIC: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";

/// The most blocks one file may span: 64 MiB at the smallest block size.
pub const MAX_BLOCKS: u32 = 131_072;
/// The most streams one file may declare.
pub const MAX_STREAMS: u32 = 65_536;
/// The most bytes one stream may hold: 64 MiB.
pub const MAX_STREAM_BYTES: u32 = 64 * 1024 * 1024;

/// The validated container layout of one file.
#[derive(Clone, Debug)]
pub(crate) struct Msf {
    block_size: u32,
    /// One block list per stream; absent streams have no list.
    streams: Vec<Option<(u32, Vec<u32>)>>,
}

fn u32le(bytes: &[u8], at: usize) -> Result<u32, Error> {
    bytes
        .get(at..at + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().expect("four bytes")))
        .ok_or(Error::Truncated)
}

impl Msf {
    /// Validates the super block and rebuilds the stream directory. The
    /// directory itself is read through the block map with strict bounds:
    /// every block number must address the file and no stream may declare
    /// more blocks than the file holds, so cycles are impossible by
    /// construction.
    pub(crate) fn parse(file: &[u8]) -> Result<Msf, Error> {
        if file.len() < 56 || file[..32] != MAGIC[..] {
            return Err(Error::NotMsf);
        }
        let block_size = u32le(file, 32)?;
        if !matches!(block_size, 512 | 1024 | 2048 | 4096) {
            return Err(Error::Invalid("unsupported block size"));
        }
        let block_count = u32le(file, 40)?;
        if block_count == 0 || block_count > MAX_BLOCKS {
            return Err(Error::Invalid("unreasonable block count"));
        }
        if u64::from(block_count) * u64::from(block_size) > file.len() as u64 {
            return Err(Error::Truncated);
        }
        let directory_bytes = u32le(file, 44)?;
        let block_map_block = u32le(file, 52)?;
        let block = |number: u32| -> Result<&[u8], Error> {
            if number >= block_count {
                return Err(Error::Invalid("block outside the file"));
            }
            let start = number as usize * block_size as usize;
            file.get(start..start + block_size as usize)
                .ok_or(Error::Truncated)
        };
        // The block map is one block listing the directory blocks.
        let map = block(block_map_block)?;
        let per_block = block_size as usize / 4;
        let directory_blocks = (directory_bytes as usize).div_ceil(block_size as usize);
        if directory_blocks > per_block || directory_blocks == 0 {
            return Err(Error::Invalid("unreasonable stream directory"));
        }
        let mut directory = Vec::with_capacity(directory_blocks * block_size as usize);
        for index in 0..directory_blocks {
            let number = u32le(map, index * 4)?;
            directory.extend_from_slice(block(number)?);
        }
        directory.truncate(directory_bytes as usize);
        // The directory: stream count, one size per stream, then the block
        // lists of the present streams.
        let stream_count = u32le(&directory, 0)?;
        if stream_count == 0 || stream_count > MAX_STREAMS {
            return Err(Error::Invalid("unreasonable stream count"));
        }
        let mut cursor = 4usize;
        let mut sizes = Vec::with_capacity(stream_count as usize);
        for _ in 0..stream_count {
            let size = u32le(&directory, cursor)?;
            cursor = cursor.checked_add(4).ok_or(Error::Truncated)?;
            if size != u32::MAX && size > MAX_STREAM_BYTES {
                return Err(Error::Invalid("unreasonable stream size"));
            }
            sizes.push(size);
        }
        let mut streams = Vec::with_capacity(stream_count as usize);
        for size in &sizes {
            if *size == u32::MAX {
                streams.push(None);
                continue;
            }
            let blocks_needed = (*size as usize).div_ceil(block_size as usize);
            if blocks_needed > block_count as usize {
                return Err(Error::Invalid("stream spans more blocks than exist"));
            }
            let mut blocks = Vec::with_capacity(blocks_needed);
            for _ in 0..blocks_needed {
                let number = u32le(&directory, cursor)?;
                cursor = cursor.checked_add(4).ok_or(Error::Truncated)?;
                if number >= block_count {
                    return Err(Error::Invalid("stream block outside the file"));
                }
                blocks.push(number);
            }
            streams.push(Some((*size, blocks)));
        }
        if cursor > directory_bytes as usize {
            return Err(Error::Truncated);
        }
        Ok(Msf {
            block_size,
            streams,
        })
    }

    pub(crate) fn stream_count(&self) -> usize {
        self.streams.len()
    }

    /// Reads one stream into a fresh owned vector.
    pub(crate) fn stream(&self, file: &[u8], index: u32) -> Result<Option<Vec<u8>>, Error> {
        let Some(entry) = self.streams.get(index as usize) else {
            return Err(Error::Invalid("stream index outside the directory"));
        };
        let Some((size, blocks)) = entry else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(*size as usize);
        for &number in blocks {
            let start = number as usize * self.block_size as usize;
            let bytes = file
                .get(start..start + self.block_size as usize)
                .ok_or(Error::Truncated)?;
            out.extend_from_slice(bytes);
        }
        out.truncate(*size as usize);
        Ok(Some(out))
    }
}
