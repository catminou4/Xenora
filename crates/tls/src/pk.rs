// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded RSA, P-256, P-384 and Ed25519 primitives for synthetic local protocol
//! peers. Arithmetic is variable-time and must not be used with production
//! secrets. P-384 and Ed25519 are provided by `xenora-cng`.
use crate::{Error, Result, der};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::cmp::Ordering;
use xenora_cng::ecc::{signature_from_der, signature_to_der};
use xenora_cng::{Curve, EcKey, Hash, ed25519};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}
impl HashAlgorithm {
    pub fn digest(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha256 => Sha256::digest(bytes).to_vec(),
            Self::Sha384 => Sha384::digest(bytes).to_vec(),
            Self::Sha512 => Sha512::digest(bytes).to_vec(),
        }
    }
    pub(crate) fn hmac(self, key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
        macro_rules! mac {
            ($hash:ty) => {{
                let mut mac =
                    Hmac::<$hash>::new_from_slice(key).expect("HMAC accepts any key size");
                for part in parts {
                    mac.update(part);
                }
                mac.finalize().into_bytes().to_vec()
            }};
        }
        match self {
            Self::Sha256 => mac!(Sha256),
            Self::Sha384 => mac!(Sha384),
            Self::Sha512 => mac!(Sha512),
        }
    }
    fn digest_info(self) -> &'static [u8] {
        match self {
            Self::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x01, 0x05, 0, 0x04, 0x20,
            ],
            Self::Sha384 => &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x02, 0x05, 0, 0x04, 0x30,
            ],
            Self::Sha512 => &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x03, 0x05, 0, 0x04, 0x40,
            ],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    RsaPkcs1(HashAlgorithm),
    RsaPss(HashAlgorithm),
    /// ECDSA over the curve of the key (P-256 or P-384), DER encoded.
    Ecdsa(HashAlgorithm),
    Ed25519,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicKey {
    Rsa { modulus: Vec<u8>, exponent: Vec<u8> },
    P256([u8; 65]),
    P384([u8; 97]),
    Ed25519([u8; 32]),
}
#[derive(Clone)]
pub enum SigningKey {
    Rsa {
        modulus: Vec<u8>,
        private_exponent: Vec<u8>,
    },
    P256([u8; 32]),
    P384([u8; 48]),
    /// The 32-byte RFC 8032 seed.
    Ed25519([u8; 32]),
}

/// Little-endian base-2^32 integer, always the width of its modulus internally.
type Nat = Vec<u32>;
fn cmp(a: &[u32], b: &[u32]) -> Ordering {
    a.iter().rev().cmp(b.iter().rev())
}
fn sub(a: &[u32], b: &[u32]) -> (Nat, bool) {
    let mut borrow = 0u64;
    let digits = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| {
            let wide = (1u64 << 32) + u64::from(a) - u64::from(b) - borrow;
            borrow = 1 - (wide >> 32);
            wide as u32
        })
        .collect();
    (digits, borrow != 0)
}
fn digits(bytes: &[u8], width: usize) -> Nat {
    let mut out = vec![0; width];
    for (i, &byte) in bytes.iter().rev().enumerate() {
        out[i / 4] |= u32::from(byte) << (8 * (i % 4));
    }
    out
}
fn bytes(a: &[u32], width: usize) -> Vec<u8> {
    let mut out: Vec<_> = a.iter().rev().flat_map(|word| word.to_be_bytes()).collect();
    out.drain(..out.len() - width);
    out
}
fn zero(a: &[u32]) -> bool {
    a.iter().all(|&word| word == 0)
}
fn hex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let nibble = |b| match b {
                b'0'..=b'9' => b - b'0',
                b'A'..=b'F' => b - b'A' + 10,
                _ => unreachable!("constant hex"),
            };
            nibble(pair[0]) * 16 + nibble(pair[1])
        })
        .collect()
}

struct Modulus {
    n: Nat,
    factor: u32,
    r2: Nat,
    one: Nat,
}
impl Modulus {
    fn new(data: &[u8]) -> Result<Self> {
        if data.is_empty()
            || data.len() > 512
            || data[0] == 0
            || data[data.len() - 1] & 1 == 0
            || data == [1]
        {
            return Err(Error::InvalidKey);
        }
        let width = data.len().div_ceil(4);
        let n = digits(data, width);
        let mut inverse = 1u32;
        for _ in 0..5 {
            inverse = inverse.wrapping_mul(2u32.wrapping_sub(n[0].wrapping_mul(inverse)));
        }
        let mut field = Self {
            n,
            factor: inverse.wrapping_neg(),
            r2: vec![0; width],
            one: vec![0; width],
        };
        let mut power = vec![0; width];
        power[0] = 1;
        for _ in 0..width * 32 {
            power = field.add(&power, &power);
        }
        field.one = power.clone();
        for _ in 0..width * 32 {
            power = field.add(&power, &power);
        }
        field.r2 = power;
        Ok(field)
    }
    fn add(&self, a: &[u32], b: &[u32]) -> Nat {
        let mut carry = 0u64;
        let sum: Nat = a
            .iter()
            .zip(b)
            .map(|(&a, &b)| {
                let w = u64::from(a) + u64::from(b) + carry;
                carry = w >> 32;
                w as u32
            })
            .collect();
        if carry != 0 || cmp(&sum, &self.n) != Ordering::Less {
            sub(&sum, &self.n).0
        } else {
            sum
        }
    }
    fn sub(&self, a: &[u32], b: &[u32]) -> Nat {
        let (diff, borrow) = sub(a, b);
        if !borrow {
            return diff;
        }
        // Wrapped subtraction plus modulus; drop the carry.
        let mut carry = 0u64;
        diff.iter()
            .zip(&self.n)
            .map(|(&a, &b)| {
                let w = u64::from(a) + u64::from(b) + carry;
                carry = w >> 32;
                w as u32
            })
            .collect()
    }
    fn mul(&self, a: &[u32], b: &[u32]) -> Nat {
        let len = self.n.len();
        let mut t = vec![0u32; 2 * len + 1];
        // Full-width multiplication then Montgomery REDC.
        for (i, &digit) in a.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &other) in b.iter().enumerate() {
                let w = u64::from(digit) * u64::from(other) + u64::from(t[i + j]) + carry;
                t[i + j] = w as u32;
                carry = w >> 32;
            }
            t[i + len] = carry as u32;
        }
        for i in 0..len {
            let factor = t[i].wrapping_mul(self.factor);
            let mut carry = 0u64;
            for (j, &digit) in self.n.iter().enumerate() {
                let w = u64::from(factor) * u64::from(digit) + u64::from(t[i + j]) + carry;
                t[i + j] = w as u32;
                carry = w >> 32;
            }
            let mut k = i + len;
            while carry != 0 && k < t.len() {
                let w = u64::from(t[k]) + carry;
                t[k] = w as u32;
                carry = w >> 32;
                k += 1;
            }
        }
        let out = &t[len..2 * len];
        if t[2 * len] != 0 || cmp(out, &self.n) != Ordering::Less {
            sub(out, &self.n).0
        } else {
            out.to_vec()
        }
    }
    fn square(&self, a: &[u32]) -> Nat {
        self.mul(a, a)
    }
    fn encode(&self, data: &[u8]) -> Result<Nat> {
        if data.len() > self.n.len() * 4 {
            return Err(Error::InvalidKey);
        }
        let raw = digits(data, self.n.len());
        if cmp(&raw, &self.n) != Ordering::Less {
            return Err(Error::InvalidKey);
        }
        Ok(self.mul(&raw, &self.r2))
    }
    fn decode(&self, a: &[u32]) -> Nat {
        let mut one = vec![0; self.n.len()];
        one[0] = 1;
        self.mul(a, &one)
    }
    fn pow(&self, base: &[u32], exp: &[u8]) -> Nat {
        let mut result = self.one.clone();
        for &byte in exp {
            for bit in (0..8).rev() {
                result = self.square(&result);
                if byte & (1 << bit) != 0 {
                    result = self.mul(&result, base);
                }
            }
        }
        result
    }
    fn inverse(&self, a: &[u32]) -> Nat {
        // Only called with the prime P-256 field or subgroup order.
        let mut two = vec![0; self.n.len()];
        two[0] = 2;
        self.pow(a, &bytes(&sub(&self.n, &two).0, self.n.len() * 4))
    }
    fn reduce_256(&self, data: &[u8]) -> Nat {
        let mut raw = digits(data, self.n.len());
        if cmp(&raw, &self.n) != Ordering::Less {
            raw = sub(&raw, &self.n).0;
        }
        self.mul(&raw, &self.r2)
    }
}

fn rsa_modulus(modulus: &[u8]) -> Result<Modulus> {
    if !(128..=512).contains(&modulus.len()) || (modulus.len() == 128 && modulus[0] < 128) {
        return Err(Error::InvalidKey);
    }
    Modulus::new(modulus)
}
fn rsa_apply(
    field: &Modulus,
    representative: &[u8],
    exponent: &[u8],
    size: usize,
) -> Result<Vec<u8>> {
    if representative.len() != size
        || exponent.is_empty()
        || exponent.len() > size
        || exponent[0] == 0
    {
        return Err(Error::InvalidKey);
    }
    let x = field.encode(representative)?;
    Ok(bytes(&field.decode(&field.pow(&x, exponent)), size))
}
fn pkcs1_encoding(hash: HashAlgorithm, message: &[u8], size: usize) -> Result<Vec<u8>> {
    let digest = hash.digest(message);
    let prefix = hash.digest_info();
    let pad = size
        .checked_sub(3 + prefix.len() + digest.len())
        .filter(|&n| n >= 8)
        .ok_or(Error::InvalidKey)?;
    let mut out = vec![0, 1];
    out.extend(std::iter::repeat_n(255, pad));
    out.push(0);
    out.extend_from_slice(prefix);
    out.extend_from_slice(&digest);
    Ok(out)
}
fn check_pss(
    hash: HashAlgorithm,
    message: &[u8],
    modulus: &[u8],
    em: &[u8],
    salt_len: usize,
) -> Result<()> {
    let em_bits = modulus.len() * 8 - modulus[0].leading_zeros() as usize - 1;
    let em_len = em_bits.div_ceil(8);
    let leading = em.len() - em_len;
    if em[..leading].iter().any(|&x| x != 0) {
        return Err(Error::InvalidSignature);
    }
    let em = &em[leading..];
    let m_hash = hash.digest(message);
    let h_len = m_hash.len();
    if salt_len > em_len || em_len < h_len + salt_len + 2 || em[em_len - 1] != 0xbc {
        return Err(Error::InvalidSignature);
    }
    let db_len = em_len - h_len - 1;
    let (masked, h) = em[..em_len - 1].split_at(db_len);
    let unused = 8 * em_len - em_bits;
    let mask = 255u8 >> unused;
    if masked[0] & !mask != 0 {
        return Err(Error::InvalidSignature);
    }
    let mut db = masked.to_vec();
    for (i, chunk) in db.chunks_mut(h_len).enumerate() {
        let mut input = h.to_vec();
        input.extend_from_slice(&(i as u32).to_be_bytes());
        for (byte, digit) in chunk.iter_mut().zip(hash.digest(&input)) {
            *byte ^= digit;
        }
    }
    db[0] &= mask;
    let delim = db_len - salt_len - 1;
    if db[..delim].iter().any(|&x| x != 0) || db[delim] != 1 {
        return Err(Error::InvalidSignature);
    }
    let mut input = vec![0; 8];
    input.extend_from_slice(&m_hash);
    input.extend_from_slice(&db[delim + 1..]);
    if hash.digest(&input) != h {
        return Err(Error::InvalidSignature);
    }
    Ok(())
}

const P: &str = "FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF";
const N: &str = "FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551";
const B: &str = "5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B";
const GX: &str = "6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296";
const GY: &str = "4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5";
struct Point {
    x: Nat,
    y: Nat,
    z: Nat,
}
impl Point {
    fn affine(f: &Modulus, x: &[u8], y: &[u8]) -> Result<Self> {
        let x = f.encode(x)?;
        let y = f.encode(y)?;
        let x2 = f.square(&x);
        let three_x = f.add(&f.add(&x, &x), &x);
        let rhs = f.add(&f.sub(&f.mul(&x2, &x), &three_x), &f.encode(&hex(B))?);
        if f.square(&y) != rhs {
            return Err(Error::InvalidKey);
        }
        Ok(Self {
            x,
            y,
            z: f.one.clone(),
        })
    }
    fn generator(f: &Modulus) -> Result<Self> {
        Self::affine(f, &hex(GX), &hex(GY))
    }
    fn infinity(f: &Modulus) -> Self {
        Self {
            x: vec![0; f.n.len()],
            y: f.one.clone(),
            z: vec![0; f.n.len()],
        }
    }
    fn is_infinity(&self) -> bool {
        zero(&self.z)
    }
    fn clone_point(&self) -> Self {
        Self {
            x: self.x.clone(),
            y: self.y.clone(),
            z: self.z.clone(),
        }
    }
    fn double(&self, f: &Modulus) -> Self {
        if self.is_infinity() || zero(&self.y) {
            return Self::infinity(f);
        }
        // Standard Jacobian doubling for a=-3.
        let delta = f.square(&self.z);
        let gamma = f.square(&self.y);
        let beta = f.mul(&self.x, &gamma);
        let alpha = f.mul(&f.sub(&self.x, &delta), &f.add(&self.x, &delta));
        let alpha = f.add(&f.add(&alpha, &alpha), &alpha);
        let four_beta = f.add(&f.add(&beta, &beta), &f.add(&beta, &beta));
        let x = f.sub(&f.square(&alpha), &f.add(&four_beta, &four_beta));
        let gamma2 = f.square(&gamma);
        let twice = f.add(&gamma2, &gamma2);
        let four = f.add(&twice, &twice);
        let y = f.sub(&f.mul(&alpha, &f.sub(&four_beta, &x)), &f.add(&four, &four));
        let z = f.sub(&f.sub(&f.square(&f.add(&self.y, &self.z)), &gamma), &delta);
        Self { x, y, z }
    }
    fn add(&self, other: &Self, f: &Modulus) -> Self {
        if self.is_infinity() {
            return other.clone_point();
        }
        if other.is_infinity() {
            return self.clone_point();
        }
        let z1z1 = f.square(&self.z);
        let z2z2 = f.square(&other.z);
        let u1 = f.mul(&self.x, &z2z2);
        let u2 = f.mul(&other.x, &z1z1);
        let s1 = f.mul(&self.y, &f.mul(&other.z, &z2z2));
        let s2 = f.mul(&other.y, &f.mul(&self.z, &z1z1));
        let h = f.sub(&u2, &u1);
        let sdiff = f.sub(&s2, &s1);
        if zero(&h) {
            return if zero(&sdiff) {
                self.double(f)
            } else {
                Self::infinity(f)
            };
        }
        let hh = f.square(&h);
        let hhh = f.mul(&h, &hh);
        let u1hh = f.mul(&u1, &hh);
        let x = f.sub(&f.sub(&f.square(&sdiff), &hhh), &f.add(&u1hh, &u1hh));
        let y = f.sub(&f.mul(&sdiff, &f.sub(&u1hh, &x)), &f.mul(&s1, &hhh));
        let z = f.mul(&f.mul(&self.z, &other.z), &h);
        Self { x, y, z }
    }
    fn multiply(&self, scalar: &[u8], f: &Modulus) -> Self {
        let mut p = Self::infinity(f);
        for &byte in scalar {
            for bit in (0..8).rev() {
                p = p.double(f);
                if byte & (1 << bit) != 0 {
                    p = p.add(self, f);
                }
            }
        }
        p
    }
    fn coordinates(&self, f: &Modulus) -> Result<(Vec<u8>, Vec<u8>)> {
        if self.is_infinity() {
            return Err(Error::InvalidKey);
        }
        let iz = f.inverse(&self.z);
        let iz2 = f.square(&iz);
        let x = f.mul(&self.x, &iz2);
        let y = f.mul(&self.y, &f.mul(&iz2, &iz));
        Ok((bytes(&f.decode(&x), 32), bytes(&f.decode(&y), 32)))
    }
}
fn fields() -> Result<(Modulus, Modulus)> {
    Ok((Modulus::new(&hex(P))?, Modulus::new(&hex(N))?))
}
fn scalar(n: &Modulus, data: &[u8]) -> Result<Nat> {
    if data.is_empty() || data.len() > 32 {
        return Err(Error::InvalidKey);
    }
    let value = n.encode(data)?;
    if zero(&value) {
        return Err(Error::InvalidKey);
    }
    Ok(value)
}
fn peer(f: &Modulus, data: &[u8]) -> Result<Point> {
    if data.len() != 65 || data[0] != 4 {
        return Err(Error::InvalidKey);
    }
    Point::affine(f, &data[1..33], &data[33..])
}

pub fn p256_public(secret: &[u8; 32]) -> Result<[u8; 65]> {
    let (f, n) = fields()?;
    scalar(&n, secret)?;
    let (x, y) = Point::generator(&f)?.multiply(secret, &f).coordinates(&f)?;
    let mut key = [0; 65];
    key[0] = 4;
    key[1..33].copy_from_slice(&x);
    key[33..].copy_from_slice(&y);
    Ok(key)
}
pub fn p256_shared(secret: &[u8; 32], public: &[u8]) -> Result<[u8; 32]> {
    let (f, n) = fields()?;
    scalar(&n, secret)?;
    let (x, _) = peer(&f, public)?.multiply(secret, &f).coordinates(&f)?;
    x.try_into().map_err(|_| Error::InvalidKey)
}
fn ecdsa_verify(public: &[u8], hash: HashAlgorithm, message: &[u8], sig: &[u8]) -> Result<()> {
    let (f, n) = fields()?;
    let mut outer = der::Reader::new(sig);
    let mut sequence = der::Reader::new(outer.expect(0x30)?.value);
    outer.finish()?;
    let r = scalar(&n, der::unsigned_integer(sequence.expect(2)?.value)?)?;
    let s = scalar(&n, der::unsigned_integer(sequence.expect(2)?.value)?)?;
    sequence.finish()?;
    let z = n.reduce_256(&hash.digest(message)[..32]);
    let inv = n.inverse(&s);
    let u1 = bytes(&n.decode(&n.mul(&z, &inv)), 32);
    let u2 = bytes(&n.decode(&n.mul(&r, &inv)), 32);
    let sum = Point::generator(&f)?
        .multiply(&u1, &f)
        .add(&peer(&f, public)?.multiply(&u2, &f), &f);
    let (x, _) = sum.coordinates(&f)?;
    if r != n.reduce_256(&x) {
        return Err(Error::InvalidSignature);
    }
    Ok(())
}
fn cng_hash(hash: HashAlgorithm) -> Hash {
    match hash {
        HashAlgorithm::Sha256 => Hash::Sha256,
        HashAlgorithm::Sha384 => Hash::Sha384,
        HashAlgorithm::Sha512 => Hash::Sha512,
    }
}

fn p384_verify(public: &[u8], hash: HashAlgorithm, message: &[u8], sig: &[u8]) -> Result<()> {
    let key = EcKey::from_public(Curve::P384, public).map_err(|_| Error::InvalidKey)?;
    let fixed = signature_from_der(Curve::P384, sig).map_err(|_| Error::InvalidSignature)?;
    match key.verify_digest(&hash.digest(message), &fixed) {
        Ok(true) => Ok(()),
        _ => Err(Error::InvalidSignature),
    }
}

fn p384_sign(secret: &[u8; 48], hash: HashAlgorithm, message: &[u8]) -> Result<Vec<u8>> {
    let key = EcKey::from_private(Curve::P384, secret).map_err(|_| Error::InvalidKey)?;
    let fixed = key
        .sign_digest(cng_hash(hash), &hash.digest(message))
        .map_err(|_| Error::InvalidKey)?;
    signature_to_der(Curve::P384, &fixed).map_err(|_| Error::InvalidKey)
}

/// EMSA-PSS with a digest-length salt (RFC 8017 section 9.1.1). The salt is
/// derived from the private exponent and the message so that signing stays
/// deterministic for these synthetic peers.
fn pss_encoding(
    hash: HashAlgorithm,
    message: &[u8],
    modulus: &[u8],
    private_exponent: &[u8],
) -> Result<Vec<u8>> {
    let em_bits = modulus.len() * 8 - modulus[0].leading_zeros() as usize - 1;
    let em_len = em_bits.div_ceil(8);
    let m_hash = hash.digest(message);
    let h_len = m_hash.len();
    let db_len = em_len
        .checked_sub(h_len + 1)
        .filter(|&len| len > h_len)
        .ok_or(Error::InvalidKey)?;
    let salt = hash.hmac(private_exponent, &[b"Xenora PSS salt", &m_hash]);
    let mut input = vec![0; 8];
    input.extend_from_slice(&m_hash);
    input.extend_from_slice(&salt);
    let h = hash.digest(&input);
    let mut db = vec![0; db_len];
    db[db_len - h_len - 1] = 1;
    db[db_len - h_len..].copy_from_slice(&salt);
    for (i, chunk) in db.chunks_mut(h_len).enumerate() {
        let mut seed = h.clone();
        seed.extend_from_slice(&(i as u32).to_be_bytes());
        for (byte, digit) in chunk.iter_mut().zip(hash.digest(&seed)) {
            *byte ^= digit;
        }
    }
    db[0] &= 255u8 >> (8 * em_len - em_bits);
    let mut encoded = vec![0; modulus.len() - em_len];
    encoded.extend(db);
    encoded.extend(h);
    encoded.push(0xbc);
    Ok(encoded)
}

fn encode_integer(raw: &[u8]) -> Vec<u8> {
    let raw = &raw[raw.iter().position(|&x| x != 0).unwrap_or(raw.len() - 1)..];
    let pad = usize::from(raw[0] & 128 != 0);
    let mut out = vec![2, (raw.len() + pad) as u8];
    if pad != 0 {
        out.push(0);
    }
    out.extend_from_slice(raw);
    out
}
fn ecdsa_sign(secret: &[u8; 32], hash: HashAlgorithm, message: &[u8]) -> Result<Vec<u8>> {
    let (f, n) = fields()?;
    let d = scalar(&n, secret)?;
    let digest = hash.digest(message);
    let z = n.reduce_256(&digest[..32]);
    let h1 = bytes(&n.decode(&z), 32);
    let mut k = vec![0; digest.len()];
    let mut v = vec![1; digest.len()];
    k = hash.hmac(&k, &[&v, &[0], secret, &h1]);
    v = hash.hmac(&k, &[&v]);
    k = hash.hmac(&k, &[&v, &[1], secret, &h1]);
    v = hash.hmac(&k, &[&v]);
    let generator = Point::generator(&f)?;
    for _ in 0..128 {
        v = hash.hmac(&k, &[&v]);
        let candidate = &v[..32];
        if let Ok(nonce) = scalar(&n, candidate) {
            let (x, _) = generator.multiply(candidate, &f).coordinates(&f)?;
            let r = n.reduce_256(&x);
            let s = n.mul(&n.inverse(&nonce), &n.add(&z, &n.mul(&r, &d)));
            if !zero(&r) && !zero(&s) {
                let r = encode_integer(&bytes(&n.decode(&r), 32));
                let s = encode_integer(&bytes(&n.decode(&s), 32));
                let mut out = vec![0x30, (r.len() + s.len()) as u8];
                out.extend(r);
                out.extend(s);
                return Ok(out);
            }
        }
        k = hash.hmac(&k, &[&v, &[0]]);
        v = hash.hmac(&k, &[&v]);
    }
    Err(Error::InvalidKey)
}

pub fn verify(
    key: &PublicKey,
    alg: SignatureAlgorithm,
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    match (key, alg) {
        (
            PublicKey::Rsa { modulus, exponent },
            SignatureAlgorithm::RsaPkcs1(hash) | SignatureAlgorithm::RsaPss(hash),
        ) => {
            let field = rsa_modulus(modulus)?;
            if exponent.last().is_none_or(|x| x & 1 == 0) || exponent.as_slice() == [1] {
                return Err(Error::InvalidKey);
            }
            let em = rsa_apply(&field, signature, exponent, modulus.len())
                .map_err(|_| Error::InvalidSignature)?;
            if matches!(alg, SignatureAlgorithm::RsaPkcs1(_)) {
                if em != pkcs1_encoding(hash, message, modulus.len())? {
                    return Err(Error::InvalidSignature);
                }
                Ok(())
            } else {
                check_pss(hash, message, modulus, &em, hash.digest(&[]).len())
            }
        }
        (PublicKey::P256(public), SignatureAlgorithm::Ecdsa(hash)) => {
            ecdsa_verify(public, hash, message, signature).map_err(|_| Error::InvalidSignature)
        }
        (PublicKey::P384(public), SignatureAlgorithm::Ecdsa(hash)) => {
            p384_verify(public, hash, message, signature)
        }
        (PublicKey::Ed25519(public), SignatureAlgorithm::Ed25519) => {
            ed25519::verify(public, message, signature).map_err(|_| Error::InvalidSignature)
        }
        _ => Err(Error::Unsupported),
    }
}
pub fn sign(key: &SigningKey, alg: SignatureAlgorithm, message: &[u8]) -> Result<Vec<u8>> {
    match (key, alg) {
        (
            SigningKey::Rsa {
                modulus,
                private_exponent,
            },
            SignatureAlgorithm::RsaPkcs1(hash),
        ) => {
            let field = rsa_modulus(modulus)?;
            rsa_apply(
                &field,
                &pkcs1_encoding(hash, message, modulus.len())?,
                private_exponent,
                modulus.len(),
            )
        }
        (
            SigningKey::Rsa {
                modulus,
                private_exponent,
            },
            SignatureAlgorithm::RsaPss(hash),
        ) => {
            let field = rsa_modulus(modulus)?;
            rsa_apply(
                &field,
                &pss_encoding(hash, message, modulus, private_exponent)?,
                private_exponent,
                modulus.len(),
            )
        }
        (SigningKey::P256(secret), SignatureAlgorithm::Ecdsa(hash)) => {
            ecdsa_sign(secret, hash, message)
        }
        (SigningKey::P384(secret), SignatureAlgorithm::Ecdsa(hash)) => {
            p384_sign(secret, hash, message)
        }
        (SigningKey::Ed25519(seed), SignatureAlgorithm::Ed25519) => ed25519::sign(seed, message)
            .map(|signature| signature.to_vec())
            .map_err(|_| Error::InvalidKey),
        _ => Err(Error::Unsupported),
    }
}

/// The public key that belongs to an elliptic-curve or Ed25519 signing key.
pub fn public_key_of(key: &SigningKey) -> Result<PublicKey> {
    match key {
        SigningKey::Rsa { .. } => Err(Error::Unsupported),
        SigningKey::P256(secret) => p256_public(secret).map(PublicKey::P256),
        SigningKey::P384(secret) => EcKey::from_private(Curve::P384, secret)
            .ok()
            .and_then(|key| key.public.try_into().ok())
            .map(PublicKey::P384)
            .ok_or(Error::InvalidKey),
        SigningKey::Ed25519(seed) => ed25519::public_key(seed)
            .map(PublicKey::Ed25519)
            .map_err(|_| Error::InvalidKey),
    }
}

/// Check that a signing key corresponds to a certificate public key.
pub fn key_pair_matches(public: &PublicKey, key: &SigningKey) -> bool {
    match (public, key) {
        (
            PublicKey::Rsa { modulus, .. },
            SigningKey::Rsa {
                modulus: private, ..
            },
        ) => {
            let algorithm = SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256);
            let challenge = b"Xenora TLS key consistency";
            modulus == private
                && sign(key, algorithm, challenge)
                    .and_then(|signature| verify(public, algorithm, challenge, &signature))
                    .is_ok()
        }
        (PublicKey::Rsa { .. }, _) | (_, SigningKey::Rsa { .. }) => false,
        _ => public_key_of(key).is_ok_and(|derived| derived == *public),
    }
}

/// Verify RSA-PSS with the same message and MGF1 hash and an explicit salt length.
pub fn verify_rsa_pss(
    key: &PublicKey,
    hash: HashAlgorithm,
    salt_len: usize,
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    let PublicKey::Rsa { modulus, exponent } = key else {
        return Err(Error::Unsupported);
    };
    let field = rsa_modulus(modulus)?;
    if exponent.last().is_none_or(|x| x & 1 == 0) || exponent.as_slice() == [1] {
        return Err(Error::InvalidKey);
    }
    let em = rsa_apply(&field, signature, exponent, modulus.len())
        .map_err(|_| Error::InvalidSignature)?;
    check_pss(hash, message, modulus, &em, salt_len)
}

/// Validate the supported public-key domain before using a certificate.
pub fn validate_public_key(key: &PublicKey) -> Result<()> {
    match key {
        PublicKey::Rsa { modulus, exponent } => {
            let field = rsa_modulus(modulus)?;
            if exponent.is_empty()
                || exponent[0] == 0
                || exponent.len() > modulus.len()
                || exponent.as_slice() == [1]
                || exponent.last().is_none_or(|x| x & 1 == 0)
            {
                return Err(Error::InvalidKey);
            }
            field.encode(exponent)?;
        }
        PublicKey::P256(public) => {
            let field = Modulus::new(&hex(P))?;
            peer(&field, public)?;
        }
        PublicKey::P384(public) => {
            EcKey::from_public(Curve::P384, public).map_err(|_| Error::InvalidKey)?;
        }
        PublicKey::Ed25519(public) => {
            ed25519::validate_public_key(public).map_err(|_| Error::InvalidKey)?;
        }
    }
    Ok(())
}
