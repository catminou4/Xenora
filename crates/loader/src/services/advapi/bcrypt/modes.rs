// SPDX-License-Identifier: GPL-3.0-or-later

//! AES-ECB, AES-CBC and AES-CFB as defined by NIST SP 800-38A, built on the
//! AES block primitive packaged with `aes-gcm`, and the PKCS#7 padding applied
//! for CNG's `BCRYPT_BLOCK_PADDING`.

use aes_gcm::aes::cipher::generic_array::GenericArray;
use aes_gcm::aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes_gcm::aes::{Aes128, Aes192, Aes256};

pub(super) const BLOCK: usize = 16;

/// One expanded AES key of any of the three sizes.
pub(super) enum BlockCipher {
    Aes128(Aes128),
    Aes192(Aes192),
    Aes256(Aes256),
}

impl BlockCipher {
    pub(super) fn new(key: &[u8]) -> Option<Self> {
        Some(match key.len() {
            16 => Self::Aes128(Aes128::new_from_slice(key).ok()?),
            24 => Self::Aes192(Aes192::new_from_slice(key).ok()?),
            32 => Self::Aes256(Aes256::new_from_slice(key).ok()?),
            _ => return None,
        })
    }

    fn encrypt(&self, block: &mut [u8; BLOCK]) {
        let block = GenericArray::from_mut_slice(block);
        match self {
            Self::Aes128(cipher) => cipher.encrypt_block(block),
            Self::Aes192(cipher) => cipher.encrypt_block(block),
            Self::Aes256(cipher) => cipher.encrypt_block(block),
        }
    }

    fn decrypt(&self, block: &mut [u8; BLOCK]) {
        let block = GenericArray::from_mut_slice(block);
        match self {
            Self::Aes128(cipher) => cipher.decrypt_block(block),
            Self::Aes192(cipher) => cipher.decrypt_block(block),
            Self::Aes256(cipher) => cipher.decrypt_block(block),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Ecb,
    Cbc,
    /// Cipher feedback with segments of `segment` bytes: 1 or [`BLOCK`].
    Cfb {
        segment: usize,
    },
}

impl Mode {
    /// The length every unpadded input must be a multiple of.
    pub(super) fn unit(self) -> usize {
        match self {
            Self::Ecb | Self::Cbc => BLOCK,
            Self::Cfb { segment } => segment,
        }
    }

    pub(super) fn uses_iv(self) -> bool {
        self != Self::Ecb
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Encrypt,
    Decrypt,
}

/// Transform `data` in place; its length is a multiple of [`Mode::unit`].
///
/// For CBC and CFB, `chain` is the initialization vector on entry and the
/// chaining value for the following call on return: the last ciphertext block
/// for CBC and the shift register for CFB. Splitting a message across calls
/// that reuse it therefore equals one call over the whole message. ECB leaves
/// it alone.
pub(super) fn transform(
    cipher: &BlockCipher,
    mode: Mode,
    direction: Direction,
    chain: &mut [u8; BLOCK],
    data: &mut [u8],
) {
    debug_assert!(data.len().is_multiple_of(mode.unit()));
    match mode {
        Mode::Ecb => {
            for block in data.as_chunks_mut::<BLOCK>().0 {
                match direction {
                    Direction::Encrypt => cipher.encrypt(block),
                    Direction::Decrypt => cipher.decrypt(block),
                }
            }
        }
        Mode::Cbc => {
            for block in data.as_chunks_mut::<BLOCK>().0 {
                match direction {
                    Direction::Encrypt => {
                        xor(block, chain);
                        cipher.encrypt(block);
                        *chain = *block;
                    }
                    Direction::Decrypt => {
                        let ciphertext = *block;
                        cipher.decrypt(block);
                        xor(block, chain);
                        *chain = ciphertext;
                    }
                }
            }
        }
        Mode::Cfb { segment } => {
            for part in data.chunks_exact_mut(segment) {
                let mut keystream = *chain;
                cipher.encrypt(&mut keystream);
                // The register always takes in ciphertext: the input when
                // decrypting and the output when encrypting.
                if direction == Direction::Decrypt {
                    shift_in(chain, part);
                }
                xor(part, &keystream);
                if direction == Direction::Encrypt {
                    shift_in(chain, part);
                }
            }
        }
    }
}

fn xor(target: &mut [u8], source: &[u8; BLOCK]) {
    for (byte, other) in target.iter_mut().zip(source) {
        *byte ^= other;
    }
}

fn shift_in(register: &mut [u8; BLOCK], ciphertext: &[u8]) {
    register.copy_within(ciphertext.len().., 0);
    register[BLOCK - ciphertext.len()..].copy_from_slice(ciphertext);
}

/// The length of `length` bytes after PKCS#7 padding, which always adds at
/// least one byte.
pub(super) fn padded_length(length: usize) -> usize {
    (length / BLOCK + 1) * BLOCK
}

/// Fill `buffer[length..]`, where `buffer` has [`padded_length`] bytes.
pub(super) fn pad(buffer: &mut [u8], length: usize) {
    let value = (buffer.len() - length) as u8;
    buffer[length..].fill(value);
}

/// The number of PKCS#7 padding bytes ending `block`, or `None` when the
/// padding is malformed. Every byte is inspected without an early exit.
pub(super) fn padding_length(block: &[u8; BLOCK]) -> Option<usize> {
    // `below(a, b)` is 0x00FF when `a < b` and zero otherwise, for bytes.
    let below = |a: u16, b: u16| a.wrapping_sub(b) >> 8;
    let count = u16::from(block[BLOCK - 1]);
    let mut bad = below(count, 1) | below(BLOCK as u16, count);
    for (index, byte) in block.iter().enumerate() {
        let from_end = (BLOCK - index) as u16;
        let inside = !below(count, from_end) & 0x00FF;
        bad |= inside & (u16::from(*byte) ^ count);
    }
    (bad == 0).then_some(usize::from(count))
}

#[cfg(test)]
mod tests {
    use super::{BLOCK, pad, padded_length, padding_length};

    /// PKCS#7 as RFC 5652 section 6.3 words it, written independently of the
    /// mask arithmetic under test.
    fn reference(block: &[u8; BLOCK]) -> Option<usize> {
        let count = usize::from(block[BLOCK - 1]);
        if !(1..=BLOCK).contains(&count) {
            return None;
        }
        block[BLOCK - count..]
            .iter()
            .all(|byte| usize::from(*byte) == count)
            .then_some(count)
    }

    #[test]
    fn padding_check_agrees_for_every_count_and_corrupted_position() {
        for count in 0..=255u8 {
            let mut block = [0x5Au8; BLOCK];
            let filled = usize::from(count).min(BLOCK);
            block[BLOCK - filled..].fill(count);
            block[BLOCK - 1] = count;
            assert_eq!(padding_length(&block), reference(&block), "count {count}");
            for position in 0..BLOCK {
                for flip in [0x01u8, 0x10, 0x80] {
                    let mut corrupt = block;
                    corrupt[position] ^= flip;
                    assert_eq!(
                        padding_length(&corrupt),
                        reference(&corrupt),
                        "count {count}, position {position}, flip {flip}"
                    );
                }
            }
        }
    }

    #[test]
    fn padding_always_adds_between_one_and_sixteen_bytes() {
        for length in 0..=48usize {
            let total = padded_length(length);
            assert!(total.is_multiple_of(BLOCK));
            assert!((1..=BLOCK).contains(&(total - length)));
            let mut buffer = vec![0u8; total];
            pad(&mut buffer, length);
            let last: &[u8; BLOCK] = buffer.last_chunk().unwrap();
            assert_eq!(padding_length(last), Some(total - length), "{length}");
        }
    }
}
