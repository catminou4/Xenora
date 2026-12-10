// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounds-checked big-endian bit reader for FLAC structures.

use crate::flac::FlacError;

/// Largest unary value this reader accepts. A valid FLAC unary code is far
/// smaller; the bound stops a corrupt stream from scanning a whole buffer.
const MAX_UNARY: u32 = 1 << 24;

/// Reads bits most-significant first from a byte slice.
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    /// Start at the first bit of `data`.
    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    /// Current absolute bit position.
    pub(crate) const fn bit_position(&self) -> usize {
        self.bit
    }

    /// Current byte position. Only meaningful after
    /// [`is_byte_aligned`](Self::is_byte_aligned) returns true.
    pub(crate) const fn byte_position(&self) -> usize {
        self.bit / 8
    }

    /// Whether the next bit starts a byte.
    pub(crate) const fn is_byte_aligned(&self) -> bool {
        self.bit.is_multiple_of(8)
    }

    /// Read up to 64 bits as an unsigned value.
    pub(crate) fn read_bits64(&mut self, count: u32) -> Result<u64, FlacError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 64 {
            return Err(FlacError::Format("a bit field is wider than 64 bits"));
        }
        let end = self
            .bit
            .checked_add(count as usize)
            .ok_or(FlacError::Truncated)?;
        if end > self.data.len() * 8 {
            return Err(FlacError::Truncated);
        }
        let mut value = 0u64;
        let mut bit = self.bit;
        let mut remaining = count as usize;
        while remaining > 0 {
            let byte = self.data[bit / 8];
            let offset = bit % 8;
            let take = (8 - offset).min(remaining);
            let shift = 8 - offset - take;
            let mask = (1u16 << take) - 1;
            value = (value << take) | u64::from(u16::from(byte) >> shift & mask);
            bit += take;
            remaining -= take;
        }
        self.bit = end;
        Ok(value)
    }

    /// Read up to 32 bits as an unsigned value.
    pub(crate) fn read_bits(&mut self, count: u32) -> Result<u32, FlacError> {
        if count > 32 {
            return Err(FlacError::Format("a bit field is wider than 32 bits"));
        }
        Ok(self.read_bits64(count)? as u32)
    }

    /// Read up to 64 bits as a two's-complement signed value.
    pub(crate) fn read_signed64(&mut self, count: u32) -> Result<i64, FlacError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 64 {
            return Err(FlacError::Format("a signed field is wider than 64 bits"));
        }
        let raw = self.read_bits64(count)?;
        let shift = 64 - count;
        Ok(((raw << shift) as i64) >> shift)
    }

    /// Read up to 32 bits as a two's-complement signed value.
    pub(crate) fn read_signed(&mut self, count: u32) -> Result<i32, FlacError> {
        if count > 32 {
            return Err(FlacError::Format("a signed field is wider than 32 bits"));
        }
        Ok(self.read_signed64(count)? as i32)
    }

    /// Read a unary code: the number of zero bits before the next one bit.
    pub(crate) fn read_unary(&mut self) -> Result<u32, FlacError> {
        let mut count = 0u32;
        loop {
            if self.read_bits(1)? == 1 {
                return Ok(count);
            }
            count += 1;
            if count > MAX_UNARY {
                return Err(FlacError::Format("the unary code is unbounded"));
            }
        }
    }
}
