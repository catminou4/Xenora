// SPDX-License-Identifier: GPL-3.0-or-later
//! Bit-level primitives for the LLVM 3.7 bitstream format.
//! See https://releases.llvm.org/3.7.0/docs/BitCodeFormat.html.

use crate::Error;

/// LLVM uses sign-and-magnitude rotation, with the otherwise unused
/// negative-zero representation denoting the minimum signed integer.
pub fn decode_sign_rotated(value: u64) -> i64 {
    match value {
        1 => i64::MIN,
        even if even & 1 == 0 => (even >> 1) as i64,
        odd => -((odd >> 1) as i64),
    }
}

pub(crate) struct Bitstream<'a> {
    bytes: &'a [u8],
    position: usize,
    limit: usize,
}

impl<'a> Bitstream<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let limit = bytes
            .len()
            .checked_mul(8)
            .ok_or(Error::Limit("bitstream length"))?;
        Ok(Self {
            bytes,
            position: 0,
            limit,
        })
    }

    pub(crate) fn position(&self) -> usize {
        self.position
    }

    pub(crate) fn remaining(&self) -> usize {
        self.limit - self.position
    }

    pub(crate) fn set_limit(&mut self, limit: usize) -> usize {
        std::mem::replace(&mut self.limit, limit)
    }

    pub(crate) fn fixed(&mut self, width: u8) -> Result<u64, Error> {
        if width > 64 || usize::from(width) > self.remaining() {
            return Err(Error::InvalidBitcode("fixed-width field"));
        }

        let mut value = 0;
        let mut written = 0;
        while written < width {
            let offset = self.position % 8;
            let take = usize::from(width - written).min(8 - offset);
            let byte = self.bytes[self.position / 8];
            let mask = (1u16 << take) - 1;
            let chunk = (u16::from(byte) >> offset) & mask;
            value |= u64::from(chunk) << written;
            self.position += take;
            written += take as u8;
        }
        Ok(value)
    }

    pub(crate) fn vbr(&mut self, width: u8) -> Result<u64, Error> {
        if !(2..=64).contains(&width) {
            return Err(Error::InvalidBitcode("variable-width field width"));
        }
        let payload_width = width - 1;
        let continuation = 1u64 << payload_width;
        let mut value = 0;
        let mut shift = 0;
        loop {
            let chunk = self.fixed(width)?;
            let payload = chunk & (continuation - 1);
            if shift >= 64 || payload > u64::MAX >> shift {
                return Err(Error::InvalidBitcode("variable-width integer overflow"));
            }
            value |= payload << shift;
            if chunk & continuation == 0 {
                return Ok(value);
            }
            shift += payload_width;
        }
    }

    pub(crate) fn char6(&mut self) -> Result<u64, Error> {
        const CHARACTERS: &[u8; 64] =
            b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        Ok(u64::from(CHARACTERS[self.fixed(6)? as usize]))
    }

    pub(crate) fn align32(&mut self) -> Result<(), Error> {
        let padding = (32 - self.position % 32) % 32;
        if self.fixed(padding as u8)? != 0 {
            return Err(Error::InvalidBitcode("nonzero word padding"));
        }
        Ok(())
    }

    pub(crate) fn blob(&mut self, length: usize) -> Result<&'a [u8], Error> {
        self.align32()?;
        let start = self.position / 8;
        if length > self.remaining() / 8 {
            return Err(Error::InvalidBitcode("truncated blob"));
        }
        self.position += length * 8;
        let bytes = &self.bytes[start..start + length];
        self.align32()?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_values_cross_byte_boundaries_lsb_first() {
        let mut reader = Bitstream::new(&[0b1110_0101, 0b1001_0010]).unwrap();
        assert_eq!(reader.fixed(3).unwrap(), 5);
        assert_eq!(reader.fixed(7).unwrap(), 92);
        assert_eq!(reader.fixed(6).unwrap(), 36);
        assert!(reader.fixed(1).is_err());
    }

    #[test]
    fn variable_width_values_and_overflow() {
        assert_eq!(Bitstream::new(&[0x3b]).unwrap().vbr(4).unwrap(), 27);
        assert_eq!(Bitstream::new(&[255, 1]).unwrap().vbr(8).unwrap(), 255);
        assert!(Bitstream::new(&[0xff; 12]).unwrap().vbr(6).is_err());
        assert!(Bitstream::new(&[0xff]).unwrap().vbr(1).is_err());
        assert!(Bitstream::new(&[0xff]).unwrap().vbr(8).is_err());
        let mut end = vec![0xff; 7];
        end.extend_from_slice(&[255, 255, 1]);
        assert_eq!(Bitstream::new(&end).unwrap().vbr(8).unwrap(), u64::MAX);
    }

    #[test]
    fn sign_rotation_includes_the_signed_extrema() {
        assert_eq!(decode_sign_rotated(0), 0);
        assert_eq!(decode_sign_rotated(1), i64::MIN);
        assert_eq!(decode_sign_rotated(2), 1);
        assert_eq!(decode_sign_rotated(3), -1);
        assert_eq!(decode_sign_rotated(u64::MAX - 1), i64::MAX);
        assert_eq!(decode_sign_rotated(u64::MAX), -i64::MAX);
    }
}
