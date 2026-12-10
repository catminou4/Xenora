// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 5869, SP 800-56A, SP 800-108, RFC 8018 and RFC 7292 derivation.
use crate::{Error, Result, hash::Hash};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ITERATIONS: u32 = 1_000_000;
const MAX_WORK: u64 = 2_000_000;
const MAX_REPEATED_BYTES: u64 = 64 * 1024 * 1024;

fn check(len: usize, inputs: &[&[u8]]) -> Result<()> {
    if len > MAX_BYTES || inputs.iter().any(|input| input.len() > MAX_BYTES) {
        return Err(Error::Limit);
    }
    Ok(())
}

fn check_repeated_input(blocks: usize, inputs: &[&[u8]]) -> Result<()> {
    let total: u64 = inputs.iter().map(|input| input.len() as u64).sum();
    if total * blocks as u64 > MAX_REPEATED_BYTES {
        return Err(Error::Limit);
    }
    Ok(())
}

fn check_iterations(iterations: u32, blocks: usize) -> Result<()> {
    if iterations == 0 {
        return Err(Error::InvalidInput);
    }
    if iterations > MAX_ITERATIONS || u64::from(iterations) * blocks as u64 > MAX_WORK {
        return Err(Error::Limit);
    }
    Ok(())
}

pub fn hkdf_extract(hash: Hash, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    hash.hmac(salt, ikm)
}

pub fn hkdf_expand(hash: Hash, prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    check(len, &[prk, info])?;
    if len > 255 * hash.len() || prk.len() < hash.len() {
        return Err(Error::InvalidInput);
    }
    check_repeated_input(len.div_ceil(hash.len()), &[prk, info])?;
    let mut output = Vec::with_capacity(len);
    let mut previous = Vec::new();
    for index in 1..=len.div_ceil(hash.len()) {
        let mut input = previous;
        input.extend_from_slice(info);
        input.push(index as u8);
        previous = hash.hmac(prk, &input);
        output.extend_from_slice(&previous);
    }
    output.truncate(len);
    Ok(output)
}

pub fn hkdf(hash: Hash, salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    check(len, &[salt, ikm, info])?;
    hkdf_expand(hash, &hkdf_extract(hash, salt, ikm), info, len)
}

/// Concatenation KDF with 32-bit big-endian counter preceding the shared secret.
pub fn concat(hash: Hash, secret: &[u8], other_info: &[u8], len: usize) -> Result<Vec<u8>> {
    check(len, &[secret, other_info])?;
    check_repeated_input(len.div_ceil(hash.len()), &[secret, other_info])?;
    let mut input = vec![0; 4];
    input.extend_from_slice(secret);
    input.extend_from_slice(other_info);
    let mut output = Vec::with_capacity(len);
    for index in 1..=len.div_ceil(hash.len()) {
        input[..4].copy_from_slice(&(index as u32).to_be_bytes());
        output.extend_from_slice(&hash.digest(&input));
    }
    output.truncate(len);
    Ok(output)
}

/// SP 800-108 counter mode using HMAC with a 32-bit counter and bit length.
pub fn counter_hmac(
    hash: Hash,
    key: &[u8],
    label: &[u8],
    context: &[u8],
    len: usize,
) -> Result<Vec<u8>> {
    check(len, &[key, label, context])?;
    check_repeated_input(len.div_ceil(hash.len()), &[key, label, context])?;
    let mut input = vec![0; 4];
    input.extend_from_slice(label);
    input.push(0);
    input.extend_from_slice(context);
    input.extend_from_slice(&((len as u32) * 8).to_be_bytes());
    let mut output = Vec::with_capacity(len);
    for index in 1..=len.div_ceil(hash.len()) {
        input[..4].copy_from_slice(&(index as u32).to_be_bytes());
        output.extend_from_slice(&hash.hmac(key, &input));
    }
    output.truncate(len);
    Ok(output)
}

pub fn pbkdf2(
    hash: Hash,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    len: usize,
) -> Result<Vec<u8>> {
    check(len, &[password, salt])?;
    let blocks = len.div_ceil(hash.len());
    check_iterations(iterations, blocks)?;
    check_repeated_input(blocks, &[salt])?;
    // Avoid repeating long password normalization on every iteration.
    let normalized;
    let password = if password.len() > hash.block_len() {
        normalized = hash.digest(password);
        &normalized
    } else {
        password
    };
    let mut input = salt.to_vec();
    input.extend_from_slice(&[0; 4]);
    let mut output = Vec::with_capacity(len);
    for index in 1..=blocks {
        input[salt.len()..].copy_from_slice(&(index as u32).to_be_bytes());
        let mut u = hash.hmac(password, &input);
        let mut block = u.clone();
        for _ in 1..iterations {
            u = hash.hmac(password, &u);
            for (a, b) in block.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        output.extend_from_slice(&block);
    }
    output.truncate(len);
    Ok(output)
}

/// PKCS#12 Appendix B. Password bytes use the caller's PKCS#12 Unicode encoding.
pub fn pkcs12_kdf(
    hash: Hash,
    password: &[u8],
    salt: &[u8],
    id: u8,
    iterations: u32,
    len: usize,
) -> Result<Vec<u8>> {
    check(len, &[password, salt])?;
    if !(1..=3).contains(&id) {
        return Err(Error::InvalidInput);
    }
    let blocks = len.div_ceil(hash.len());
    check_iterations(iterations, blocks)?;
    check_repeated_input(blocks, &[password, salt])?;
    let v = hash.block_len();
    let mut input = vec![id; v];
    for source in [salt, password] {
        input.extend(
            source
                .iter()
                .copied()
                .cycle()
                .take(source.len().div_ceil(v) * v),
        );
    }
    let mut output = Vec::with_capacity(len);
    for _ in 0..blocks {
        let mut a = hash.digest(&input);
        for _ in 1..iterations {
            a = hash.digest(&a);
        }
        let b: Vec<u8> = a.iter().copied().cycle().take(v).collect();
        for chunk in input[v..].chunks_exact_mut(v) {
            let mut carry = 1u16;
            for (x, &y) in chunk.iter_mut().zip(&b).rev() {
                let sum = u16::from(*x) + u16::from(y) + carry;
                *x = sum as u8;
                carry = sum >> 8;
            }
        }
        output.extend_from_slice(&a);
    }
    output.truncate(len);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    #[test]
    fn hkdf_rfc5869_case_1() {
        let hash = Hash::Sha256;
        let salt: Vec<u8> = (0..13).collect();
        let info: Vec<u8> = (0xf0..=0xf9).collect();
        let prk = hkdf_extract(hash, &salt, &[0x0b; 22]);
        assert_eq!(
            hex(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        assert_eq!(
            hex(&hkdf_expand(hash, &prk, &info, 42).unwrap()),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        assert_eq!(
            hkdf_expand(hash, &prk, &info, 255 * 32 + 1),
            Err(Error::InvalidInput)
        );
    }
    // Independently generated with OpenSSL 3.5.9: KBKDF, SSKDF and PKCS12KDF.
    #[test]
    fn independent_multiblock_known_answers() {
        assert_eq!(
            hex(&counter_hmac(Hash::Sha256, b"secret", b"label", b"context", 42).unwrap()),
            "cd72feadca2c481202d4b7833f0af8d66a2f4426683c5c4a313208b514e6bfea2efa78aca822fc473562"
        );
        assert_eq!(
            hex(&concat(Hash::Sha256, b"secret", b"context", 42).unwrap()),
            "2e0ae1aeba74ee0060feed145885ac1462fc559b5229cb13d6dc443488226a3fb538c57aa7da0e629228"
        );
        let password = [0, b's', 0, b'm', 0, b'e', 0, b'g', 0, 0];
        let salt = [0x0a, 0x58, 0xcf, 0x64, 0x53, 0x0d, 0x82, 0x3f];
        assert_eq!(
            hex(&pkcs12_kdf(Hash::Sha1, &password, &salt, 1, 1, 24).unwrap()),
            "8aaae6297b6cb04642ab5b077851284eb7128f1a2a7fbca3"
        );
        assert_eq!(
            pkcs12_kdf(Hash::Sha1, &password, &salt, 4, 1, 24),
            Err(Error::InvalidInput)
        );
        assert_eq!(
            pbkdf2(Hash::Sha1, b"", b"", 1_000_001, 24),
            Err(Error::Limit)
        );
    }
    #[test]
    fn pbkdf2_rfc6070() {
        assert_eq!(
            hex(&pbkdf2(Hash::Sha1, b"password", b"salt", 1, 20).unwrap()),
            "0c60c80f961f0e71f3a9b524af6012062fe037a6"
        );
        assert_eq!(
            hex(&pbkdf2(Hash::Sha1, b"password", b"salt", 2, 20).unwrap()),
            "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"
        );
        assert_eq!(
            hex(&pbkdf2(
                Hash::Sha1,
                b"passwordPASSWORDpassword",
                b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
                4096,
                25
            )
            .unwrap()),
            "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038"
        );
        assert_eq!(
            pbkdf2(Hash::Sha1, b"", b"", 0, 20),
            Err(Error::InvalidInput)
        );
    }
}
