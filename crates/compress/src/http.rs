// SPDX-License-Identifier: GPL-3.0-or-later
//! The `gzip` (RFC 1952) and `deflate` (RFC 9110 section 8.4.1.2: the zlib
//! format of RFC 1950) HTTP content codings, decoding only.

use crate::crc32::crc32_update;
use crate::mszip::inflate_to_end;
use crate::{CompressError, Result};

const FHCRC: u8 = 2;
const FEXTRA: u8 = 4;
const FNAME: u8 = 8;
const FCOMMENT: u8 = 16;

fn take<'a>(input: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (head, tail) = input
        .split_at_checked(count)
        .ok_or(CompressError::Truncated)?;
    *input = tail;
    Ok(head)
}

fn skip_text(input: &mut &[u8]) -> Result<()> {
    let end = input
        .iter()
        .position(|&byte| byte == 0)
        .ok_or(CompressError::Truncated)?;
    take(input, end + 1).map(drop)
}

fn member(input: &mut &[u8], out: &mut Vec<u8>, max_output: usize) -> Result<()> {
    let start = *input;
    let header = take(input, 10)?;
    let flags = header[3];
    if header[..3] != [0x1f, 0x8b, 8] || flags & 0xe0 != 0 {
        return Err(CompressError::Corrupt);
    }
    if flags & FEXTRA != 0 {
        let length = take(input, 2)?;
        take(
            input,
            usize::from(u16::from_le_bytes([length[0], length[1]])),
        )?;
    }
    if flags & FNAME != 0 {
        skip_text(input)?;
    }
    if flags & FCOMMENT != 0 {
        skip_text(input)?;
    }
    if flags & FHCRC != 0 {
        let covered = &start[..start.len() - input.len()];
        let expected = take(input, 2)?;
        if (crc32_update(0, covered) as u16).to_le_bytes() != expected {
            return Err(CompressError::CrcMismatch);
        }
    }
    let (plain, used) = inflate_to_end(input, max_output - out.len())?;
    take(input, used)?;
    let trailer = take(input, 8)?;
    if crc32_update(0, &plain).to_le_bytes() != trailer[..4] {
        return Err(CompressError::CrcMismatch);
    }
    // ISIZE is the plaintext length modulo 2^32.
    if (plain.len() as u32).to_le_bytes() != trailer[4..] {
        return Err(CompressError::Corrupt);
    }
    out.extend_from_slice(&plain);
    Ok(())
}

/// Decode a gzip stream of one or more members. Bytes after the last member
/// are an error.
pub fn gzip(mut input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let max_output = max_output.min(crate::MAX_OUTPUT);
    let mut out = Vec::new();
    loop {
        member(&mut input, &mut out, max_output)?;
        if input.is_empty() {
            return Ok(out);
        }
    }
}

fn adler32(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    // 5552 is the longest run that cannot overflow the sums.
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MODULUS;
        b %= MODULUS;
    }
    b << 16 | a
}

/// Decode one zlib stream without a preset dictionary.
pub fn zlib(mut input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let header = take(&mut input, 2)?;
    let (method, flags) = (header[0], header[1]);
    if method & 0x0f != 8
        || method >> 4 > 7
        || !u16::from_be_bytes([method, flags]).is_multiple_of(31)
    {
        return Err(CompressError::Corrupt);
    }
    if flags & 0x20 != 0 {
        return Err(CompressError::Unsupported);
    }
    let (plain, used) = inflate_to_end(input, max_output)?;
    take(&mut input, used)?;
    if take(&mut input, 4)? != adler32(&plain).to_be_bytes() {
        return Err(CompressError::CrcMismatch);
    }
    if !input.is_empty() {
        return Err(CompressError::Corrupt);
    }
    Ok(plain)
}
