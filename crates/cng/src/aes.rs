// SPDX-License-Identifier: GPL-3.0-or-later
//! FIPS 197 AES and SP 800-38A CBC, with PKCS#7 padding for PBE.
use crate::{Error, Result};

fn multiply(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0;
    for _ in 0..8 {
        z ^= x & 0u8.wrapping_sub(y & 1);
        x = (x << 1) ^ (0x1b & 0u8.wrapping_sub(x >> 7));
        y >>= 1;
    }
    z
}

fn inverse(x: u8) -> u8 {
    let mut result = 1;
    for _ in 0..7 {
        result = multiply(result, x);
        result = multiply(result, result);
    }
    result
}

fn substitute(x: u8) -> u8 {
    let x = inverse(x);
    x ^ x.rotate_left(1) ^ x.rotate_left(2) ^ x.rotate_left(3) ^ x.rotate_left(4) ^ 0x63
}

fn reverse_substitute(x: u8) -> u8 {
    inverse(x.rotate_left(1) ^ x.rotate_left(3) ^ x.rotate_left(6) ^ 0x05)
}

struct ExpandedKey(Vec<[u8; 16]>);

impl ExpandedKey {
    fn new(key: &[u8]) -> Result<Self> {
        let words = key.len() / 4;
        if !matches!(key.len(), 16 | 24 | 32) {
            return Err(Error::InvalidKey);
        }
        let rounds = words + 6;
        let mut expanded = key.to_vec();
        let mut rcon = 1;
        for index in words..4 * (rounds + 1) {
            let start = 4 * (index - 1);
            let mut word: [u8; 4] = expanded[start..start + 4].try_into().unwrap();
            if index % words == 0 {
                word.rotate_left(1);
                word = word.map(substitute);
                word[0] ^= rcon;
                rcon = multiply(rcon, 2);
            } else if words == 8 && index % words == 4 {
                word = word.map(substitute);
            }
            for (offset, byte) in word.into_iter().enumerate() {
                expanded.push(byte ^ expanded[4 * (index - words) + offset]);
            }
        }
        let round_keys = expanded.as_chunks::<16>().0.to_vec();
        expanded.fill(0);
        Ok(Self(round_keys))
    }

    fn add_key(&self, block: &mut [u8; 16], round: usize) {
        for (byte, key) in block.iter_mut().zip(self.0[round]) {
            *byte ^= key;
        }
    }

    fn shift(block: &mut [u8; 16], inverse: bool) {
        let source = *block;
        for row in 0..4 {
            for col in 0..4 {
                let shift = if inverse { 4 - row } else { row };
                block[4 * col + row] = source[4 * ((col + shift) % 4) + row];
            }
        }
    }

    fn mix(block: &mut [u8; 16], inverse: bool) {
        let coefficients = if inverse {
            [14, 11, 13, 9]
        } else {
            [2, 3, 1, 1]
        };
        for column in block.as_chunks_mut::<4>().0 {
            let source = *column;
            for (row, output) in column.iter_mut().enumerate() {
                *output = (0..4).fold(0, |sum, i| {
                    sum ^ multiply(source[(row + i) % 4], coefficients[i])
                });
            }
        }
    }

    fn encrypt(&self, block: &mut [u8; 16]) {
        let rounds = self.0.len() - 1;
        self.add_key(block, 0);
        for round in 1..=rounds {
            *block = block.map(substitute);
            Self::shift(block, false);
            if round != rounds {
                Self::mix(block, false);
            }
            self.add_key(block, round);
        }
    }

    fn decrypt(&self, block: &mut [u8; 16]) {
        let rounds = self.0.len() - 1;
        self.add_key(block, rounds);
        for round in (0..rounds).rev() {
            Self::shift(block, true);
            *block = block.map(reverse_substitute);
            self.add_key(block, round);
            if round != 0 {
                Self::mix(block, true);
            }
        }
    }
}

impl Drop for ExpandedKey {
    fn drop(&mut self) {
        self.0.fill([0; 16]);
    }
}

pub fn encrypt_cbc(key: &[u8], iv: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>> {
    let key = ExpandedKey::new(key)?;
    let padding = 16 - plaintext.len() % 16;
    let mut bytes = plaintext.to_vec();
    bytes.resize(bytes.len() + padding, padding as u8);
    let mut previous = *iv;
    for block in bytes.as_chunks_mut::<16>().0 {
        for (byte, prior) in block.iter_mut().zip(previous) {
            *byte ^= prior;
        }
        key.encrypt(block);
        previous = *block;
    }
    Ok(bytes)
}

pub fn decrypt_cbc(key: &[u8], iv: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(Error::InvalidEncoding);
    }
    let key = ExpandedKey::new(key)?;
    let mut bytes = ciphertext.to_vec();
    let mut previous = *iv;
    for block in bytes.as_chunks_mut::<16>().0 {
        let next = *block;
        key.decrypt(block);
        for (byte, prior) in block.iter_mut().zip(previous) {
            *byte ^= prior;
        }
        previous = next;
    }
    let padding = usize::from(bytes[bytes.len() - 1]);
    if !(1..=16).contains(&padding)
        || !bytes[bytes.len() - padding..]
            .iter()
            .all(|b| usize::from(*b) == padding)
    {
        bytes.fill(0);
        return Err(Error::InvalidPadding);
    }
    bytes.truncate(bytes.len() - padding);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips_197_aes128() {
        let key =
            ExpandedKey::new(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]).unwrap();
        let plaintext = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let mut block = plaintext;
        key.encrypt(&mut block);
        assert_eq!(
            block,
            [
                0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
                0xc5, 0x5a
            ]
        );
        key.decrypt(&mut block);
        assert_eq!(block, plaintext);
    }
}
