// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 8439 ChaCha20-Poly1305 and the XChaCha20-Poly1305 construction of
//! draft-irtf-cfrg-xchacha-03. Tag comparison does not depend on the data; the
//! rest of the module makes no side-channel claim.
use crate::{Error, Result};

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const XNONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;
/// Largest message or associated data admitted by one call.
pub const MAX_INPUT: usize = 16 * 1024 * 1024;

// RFC 8439 section 2.3: "expand 32-byte k".
const SIGMA: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn quarter(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}

fn rounds(state: &mut [u32; 16]) {
    for _ in 0..10 {
        quarter(state, 0, 4, 8, 12);
        quarter(state, 1, 5, 9, 13);
        quarter(state, 2, 6, 10, 14);
        quarter(state, 3, 7, 11, 15);
        quarter(state, 0, 5, 10, 15);
        quarter(state, 1, 6, 11, 12);
        quarter(state, 2, 7, 8, 13);
        quarter(state, 3, 4, 9, 14);
    }
}

fn initial(key: &[u8; KEY_LEN], tail: &[u8; 16]) -> [u32; 16] {
    let mut state = [0; 16];
    state[..4].copy_from_slice(&SIGMA);
    for (slot, chunk) in state[4..12].iter_mut().zip(key.as_chunks::<4>().0) {
        *slot = u32::from_le_bytes(*chunk);
    }
    for (slot, chunk) in state[12..].iter_mut().zip(tail.as_chunks::<4>().0) {
        *slot = u32::from_le_bytes(*chunk);
    }
    state
}

/// One 64-byte keystream block (RFC 8439 section 2.3).
pub fn block(key: &[u8; KEY_LEN], counter: u32, nonce: &[u8; NONCE_LEN]) -> [u8; 64] {
    let mut tail = [0; 16];
    tail[..4].copy_from_slice(&counter.to_le_bytes());
    tail[4..].copy_from_slice(nonce);
    let start = initial(key, &tail);
    let mut state = start;
    rounds(&mut state);
    let mut output = [0; 64];
    for ((bytes, mixed), first) in output
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(state)
        .zip(start)
    {
        *bytes = mixed.wrapping_add(first).to_le_bytes();
    }
    output
}

/// HChaCha20 subkey derivation (draft-irtf-cfrg-xchacha-03 section 2.2).
pub fn hchacha20(key: &[u8; KEY_LEN], nonce: &[u8; 16]) -> [u8; KEY_LEN] {
    let mut state = initial(key, nonce);
    rounds(&mut state);
    let mut output = [0; KEY_LEN];
    for (bytes, value) in output
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(state[..4].iter().chain(&state[12..]))
    {
        *bytes = value.to_le_bytes();
    }
    output
}

fn xor_stream(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], first: u32, data: &mut [u8]) {
    // MAX_INPUT keeps the block counter far below its 32-bit bound.
    for (counter, chunk) in (first..).zip(data.chunks_mut(64)) {
        for (byte, pad) in chunk.iter_mut().zip(block(key, counter, nonce)) {
            *byte ^= pad;
        }
    }
}

/// Poly1305 (RFC 8439 section 2.5) with five 26-bit limbs.
struct Poly1305 {
    r: [u64; 5],
    h: [u64; 5],
    s: [u8; 16],
}

const LIMB: u64 = (1 << 26) - 1;

impl Poly1305 {
    fn new(key: &[u8; 32]) -> Self {
        Self {
            r: [
                u64::from(word(&key[0..])) & 0x03ff_ffff,
                u64::from(word(&key[3..]) >> 2) & 0x03ff_ff03,
                u64::from(word(&key[6..]) >> 4) & 0x03ff_c0ff,
                u64::from(word(&key[9..]) >> 6) & 0x03f0_3fff,
                u64::from(word(&key[12..]) >> 8) & 0x000f_ffff,
            ],
            h: [0; 5],
            s: key[16..32].try_into().expect("fixed key width"),
        }
    }

    fn absorb(&mut self, block: &[u8; 16], high: u64) {
        let [r0, r1, r2, r3, r4] = self.r;
        let h0 = self.h[0] + (u64::from(word(&block[0..])) & LIMB);
        let h1 = self.h[1] + (u64::from(word(&block[3..]) >> 2) & LIMB);
        let h2 = self.h[2] + (u64::from(word(&block[6..]) >> 4) & LIMB);
        let h3 = self.h[3] + (u64::from(word(&block[9..]) >> 6) & LIMB);
        let h4 = self.h[4] + (u64::from(word(&block[12..]) >> 8) | high << 24);
        let mut d = [
            h0 * r0 + 5 * (h1 * r4 + h2 * r3 + h3 * r2 + h4 * r1),
            h0 * r1 + h1 * r0 + 5 * (h2 * r4 + h3 * r3 + h4 * r2),
            h0 * r2 + h1 * r1 + h2 * r0 + 5 * (h3 * r4 + h4 * r3),
            h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + 5 * h4 * r4,
            h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0,
        ];
        for i in 0..4 {
            d[i + 1] += d[i] >> 26;
            d[i] &= LIMB;
        }
        d[0] += 5 * (d[4] >> 26);
        d[4] &= LIMB;
        d[1] += d[0] >> 26;
        d[0] &= LIMB;
        self.h = d;
    }

    /// Absorb data zero-padded to a multiple of 16 bytes, as the AEAD does.
    fn padded(&mut self, data: &[u8]) {
        let (blocks, rest) = data.as_chunks::<16>();
        for block in blocks {
            self.absorb(block, 1);
        }
        if !rest.is_empty() {
            let mut block = [0; 16];
            block[..rest.len()].copy_from_slice(rest);
            self.absorb(&block, 1);
        }
    }

    /// The one-shot message form, whose last partial block is not zero-padded.
    fn message(&mut self, data: &[u8]) {
        let (blocks, rest) = data.as_chunks::<16>();
        for block in blocks {
            self.absorb(block, 1);
        }
        if !rest.is_empty() {
            let mut block = [0; 16];
            block[..rest.len()].copy_from_slice(rest);
            block[rest.len()] = 1;
            self.absorb(&block, 0);
        }
    }

    fn finish(self) -> [u8; TAG_LEN] {
        let mut h = self.h;
        for i in 1..4 {
            h[i + 1] += h[i] >> 26;
            h[i] &= LIMB;
        }
        h[0] += 5 * (h[4] >> 26);
        h[4] &= LIMB;
        h[1] += h[0] >> 26;
        h[0] &= LIMB;
        // Compute h - p and select it when it does not borrow.
        let mut g = h;
        g[0] += 5;
        for i in 0..4 {
            g[i + 1] += g[i] >> 26;
            g[i] &= LIMB;
        }
        let select = 0u64.wrapping_sub(g[4] >> 26);
        g[4] &= LIMB;
        for (value, reduced) in h.iter_mut().zip(g) {
            *value = (*value & !select) | (reduced & select);
        }
        let low = h[0] | h[1] << 26 | h[2] << 52;
        let high = h[2] >> 12 | h[3] << 14 | h[4] << 40;
        let value = u128::from(low) | u128::from(high) << 64;
        value
            .wrapping_add(u128::from_le_bytes(self.s))
            .to_le_bytes()
    }
}

/// One-time Poly1305 authenticator over an unpadded message.
pub fn poly1305(key: &[u8; 32], message: &[u8]) -> Result<[u8; TAG_LEN]> {
    if message.len() > MAX_INPUT {
        return Err(Error::Limit);
    }
    let mut mac = Poly1305::new(key);
    mac.message(message);
    Ok(mac.finish())
}

fn tag(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> [u8; TAG_LEN] {
    let one_time = block(key, 0, nonce);
    let mut mac = Poly1305::new(one_time[..32].try_into().expect("block prefix"));
    mac.padded(aad);
    mac.padded(ciphertext);
    let mut lengths = [0; 16];
    lengths[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lengths[8..].copy_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    mac.absorb(&lengths, 1);
    mac.finish()
}

fn fixed<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    bytes.try_into().map_err(|_| Error::InvalidInput)
}

/// ChaCha20-Poly1305 encryption, returning ciphertext followed by the tag.
pub fn seal(key: &[u8], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let key = fixed::<KEY_LEN>(key).map_err(|_| Error::InvalidKey)?;
    let nonce = fixed::<NONCE_LEN>(nonce)?;
    if aad.len() > MAX_INPUT || plaintext.len() > MAX_INPUT {
        return Err(Error::Limit);
    }
    let mut output = plaintext.to_vec();
    xor_stream(&key, &nonce, 1, &mut output);
    let tag = tag(&key, &nonce, aad, &output);
    output.extend_from_slice(&tag);
    Ok(output)
}

/// ChaCha20-Poly1305 decryption. No plaintext is released unless the tag matches.
pub fn open(key: &[u8], nonce: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    let key = fixed::<KEY_LEN>(key).map_err(|_| Error::InvalidKey)?;
    let nonce = fixed::<NONCE_LEN>(nonce)?;
    if aad.len() > MAX_INPUT || sealed.len() > MAX_INPUT + TAG_LEN {
        return Err(Error::Limit);
    }
    let split = sealed
        .len()
        .checked_sub(TAG_LEN)
        .ok_or(Error::AuthenticationFailed)?;
    let (ciphertext, received) = sealed.split_at(split);
    let difference = tag(&key, &nonce, aad, ciphertext)
        .iter()
        .zip(received)
        .fold(0, |bits, (a, b)| bits | (a ^ b));
    if std::hint::black_box(difference) != 0 {
        return Err(Error::AuthenticationFailed);
    }
    let mut output = ciphertext.to_vec();
    xor_stream(&key, &nonce, 1, &mut output);
    Ok(output)
}

fn extended(key: &[u8], nonce: &[u8]) -> Result<([u8; KEY_LEN], [u8; NONCE_LEN])> {
    let key = fixed::<KEY_LEN>(key).map_err(|_| Error::InvalidKey)?;
    let nonce = fixed::<XNONCE_LEN>(nonce)?;
    let subkey = hchacha20(&key, nonce[..16].try_into().expect("nonce prefix"));
    let mut short = [0; NONCE_LEN];
    short[4..].copy_from_slice(&nonce[16..]);
    Ok((subkey, short))
}

/// XChaCha20-Poly1305 encryption with a 24-byte nonce.
pub fn xseal(key: &[u8], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let (subkey, nonce) = extended(key, nonce)?;
    seal(&subkey, &nonce, aad, plaintext)
}

/// XChaCha20-Poly1305 decryption with a 24-byte nonce.
pub fn xopen(key: &[u8], nonce: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    let (subkey, nonce) = extended(key, nonce)?;
    open(&subkey, &nonce, aad, sealed)
}
