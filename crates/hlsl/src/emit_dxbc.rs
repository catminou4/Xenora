// SPDX-License-Identifier: GPL-3.0-or-later
//! DXBC byte emission helpers.
use xenora_dxbc::container::Chunk;

pub fn chunk<'a>(fourcc: [u8; 4], data: &'a [u8]) -> Chunk<'a> {
    Chunk { fourcc, data }
}

pub fn cstring(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0)
    }
}

pub fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes())
}
