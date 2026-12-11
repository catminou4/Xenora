//! Arbitrarily aligned little-endian bitfields of width 1 through 32.

use crate::Error;

pub(crate) fn bit_mask(width: u8) -> u32 {
    u32::MAX >> (32 - width)
}

pub(crate) fn sign_extend(value: u32, width: u8) -> i64 {
    let shift = 32 - width;
    i64::from(((value << shift) as i32) >> shift)
}

pub(crate) fn representable_range(width: u8, signed: bool) -> (i64, i64) {
    if signed {
        (-(1i64 << (width - 1)), (1i64 << (width - 1)) - 1)
    } else {
        (0, i64::from(bit_mask(width)))
    }
}

fn validate_bits(payload: &[u8], offset: u32, width: u8) -> Result<(), Error> {
    if !(1..=32).contains(&width) {
        return Err(Error::InvalidRange);
    }
    if u64::from(offset) + u64::from(width) > (payload.len() as u64).saturating_mul(8) {
        return Err(Error::InvalidBuffer);
    }
    Ok(())
}

pub fn extract_bits(payload: &[u8], offset: u32, width: u8) -> Result<u32, Error> {
    validate_bits(payload, offset, width)?;
    let mut value = 0;
    for bit in 0..u32::from(width) {
        let pos = u64::from(offset) + u64::from(bit);
        value |= u32::from((payload[(pos / 8) as usize] >> (pos % 8)) & 1) << bit;
    }
    Ok(value)
}

pub fn insert_bits(payload: &mut [u8], offset: u32, width: u8, value: u32) -> Result<(), Error> {
    validate_bits(payload, offset, width)?;
    if value & !bit_mask(width) != 0 {
        return Err(Error::ValueOutOfRange);
    }
    for bit in 0..u32::from(width) {
        let pos = u64::from(offset) + u64::from(bit);
        let mask = 1 << (pos % 8);
        let byte = &mut payload[(pos / 8) as usize];
        *byte = (*byte & !mask) | (((value >> bit) as u8 & 1) << (pos % 8));
    }
    Ok(())
}
