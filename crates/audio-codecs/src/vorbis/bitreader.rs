// SPDX-License-Identifier: GPL-3.0-or-later

//! The bit packing convention of Vorbis I section 2.
//!
//! Vorbis fills each octet from its least significant bit upward, and it
//! reads the fields of a packet in that order. When a field is an unsigned
//! number, the first bit read is its least significant bit, so the number is
//! little-endian both inside an octet and across octets.
//!
//! Huffman codewords are the one exception: section 3.2.1 says that a
//! codeword is read bit by bit from left to right, with its leftmost bit as
//! the most significant bit. `Codebook::read` therefore assembles codewords
//! with the first bit read as the most significant bit.

use crate::CodecError;

/// A cursor over the bits of one Vorbis packet.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    /// Start at the first bit of `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    /// The number of bits read so far.
    pub fn position(&self) -> usize {
        self.bit
    }

    /// The number of bits that were not read yet.
    pub fn bits_left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.bit)
    }

    /// True when every bit was read.
    pub fn is_exhausted(&self) -> bool {
        self.bits_left() == 0
    }

    /// Read one bit.
    pub fn read_bit(&mut self) -> Result<u32, CodecError> {
        if self.bit >= self.data.len() * 8 {
            return Err(CodecError::Format("the Vorbis packet ended early"));
        }
        let byte = self.data[self.bit >> 3];
        let bit = u32::from((byte >> (self.bit & 7)) & 1);
        self.bit += 1;
        Ok(bit)
    }

    /// Read an unsigned number of `count` bits, least significant bit first.
    pub fn read_bits(&mut self, count: u32) -> Result<u32, CodecError> {
        let value = self.read_bits_u64(count)?;
        u32::try_from(value).map_err(|_| CodecError::Format("a Vorbis field is too wide"))
    }

    /// Read an unsigned number of up to 64 bits.
    pub fn read_bits_u64(&mut self, count: u32) -> Result<u64, CodecError> {
        if count > 64 {
            return Err(CodecError::Format("a Vorbis field is too wide"));
        }
        if count as usize > self.bits_left() {
            return Err(CodecError::Format("the Vorbis packet ended early"));
        }
        let mut value = 0u64;
        let mut read = 0u32;
        while read < count {
            let available = 8 - (self.bit & 7);
            let take = available.min((count - read) as usize);
            let byte = self.data[self.bit >> 3];
            let mask = if take == 8 {
                0xffu32
            } else {
                (1u32 << take) - 1
            };
            let piece = (u32::from(byte) >> (self.bit & 7)) & mask;
            value |= u64::from(piece) << read;
            self.bit += take;
            read += take as u32;
        }
        Ok(value)
    }
}

/// `ilog(x)` of Vorbis I section 9.2.1: the position of the highest set bit
/// plus one, and zero for zero.
pub fn ilog(value: u32) -> u32 {
    32 - value.leading_zeros()
}

#[cfg(test)]
mod tests {
    use super::{BitReader, ilog};

    #[test]
    fn reads_least_significant_bit_first() {
        let mut reader = BitReader::new(&[0b0000_0001, 0b0000_0010]);
        assert_eq!(reader.read_bit().expect("bit"), 1);
        assert_eq!(reader.read_bits(7).expect("seven bits"), 0);
        assert_eq!(reader.read_bits(4).expect("four bits"), 0b0010);
    }

    #[test]
    fn reads_a_wide_field() {
        let mut reader = BitReader::new(&[0xff; 8]);
        assert_eq!(reader.read_bits_u64(63).expect("63 bits"), (1u64 << 63) - 1);
        let mut reader = BitReader::new(&[0xff; 8]);
        assert_eq!(reader.read_bits_u64(64).expect("64 bits"), u64::MAX);
    }

    #[test]
    fn reads_across_octets() {
        let mut reader = BitReader::new(&[0xff, 0x01]);
        assert_eq!(reader.read_bits(9).expect("nine bits"), 0x1ff);
        assert_eq!(reader.bits_left(), 7);
    }

    #[test]
    fn refuses_to_read_past_the_end() {
        let mut reader = BitReader::new(&[0]);
        assert!(reader.read_bits(9).is_err());
        assert!(reader.read_bits(8).is_ok());
        assert!(reader.read_bit().is_err());
    }

    #[test]
    fn ilog_matches_the_definition() {
        assert_eq!(ilog(0), 0);
        assert_eq!(ilog(1), 1);
        assert_eq!(ilog(2), 2);
        assert_eq!(ilog(3), 2);
        assert_eq!(ilog(4), 3);
        assert_eq!(ilog(255), 8);
        assert_eq!(ilog(256), 9);
    }
}
