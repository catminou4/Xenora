// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 8032 Ed25519 (pure variant). Private-key arithmetic is variable-time and
//! intended for local synthetic research.
//!
//! Verification is deliberately stricter than the minimum in RFC 8032: `S` must
//! be below the group order, point encodings must be canonical, `A` and `R` of
//! small order are refused, and the group equation is checked without the
//! cofactor.
use crate::{Error, Result, bigint::BigNat, hash::Hash};

pub const SEED_LEN: usize = 32;
pub const PUBLIC_LEN: usize = 32;
pub const SIGNATURE_LEN: usize = 64;
/// Largest message admitted by one signing or verification call.
pub const MAX_MESSAGE: usize = 1024 * 1024;

const MASK: u64 = (1 << 51) - 1;

/// An element of GF(2^255-19) in five 51-bit limbs.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0; 5]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    fn small(value: u64) -> Self {
        Self([value, 0, 0, 0, 0]).carry()
    }

    fn carry(self) -> Self {
        let mut l = self.0;
        for i in 0..4 {
            l[i + 1] += l[i] >> 51;
            l[i] &= MASK;
        }
        l[0] += 19 * (l[4] >> 51);
        l[4] &= MASK;
        l[1] += l[0] >> 51;
        l[0] &= MASK;
        Self(l)
    }

    fn add(self, other: Self) -> Self {
        let mut l = self.0;
        for (a, b) in l.iter_mut().zip(other.0) {
            *a += b;
        }
        Self(l).carry()
    }

    fn sub(self, other: Self) -> Self {
        // Add 4p first so no limb underflows.
        const FOUR_P: [u64; 5] = [(MASK - 18) * 4, MASK * 4, MASK * 4, MASK * 4, MASK * 4];
        let mut l = self.0;
        for ((a, b), p) in l.iter_mut().zip(other.0).zip(FOUR_P) {
            *a = *a + p - b;
        }
        Self(l).carry()
    }

    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }

    fn mul(self, other: Self) -> Self {
        let a = self.0.map(u128::from);
        let b = other.0.map(u128::from);
        let mut d = [
            a[0] * b[0] + 19 * (a[1] * b[4] + a[2] * b[3] + a[3] * b[2] + a[4] * b[1]),
            a[0] * b[1] + a[1] * b[0] + 19 * (a[2] * b[4] + a[3] * b[3] + a[4] * b[2]),
            a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + 19 * (a[3] * b[4] + a[4] * b[3]),
            a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + 19 * a[4] * b[4],
            a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0],
        ];
        let mut l = [0u64; 5];
        for i in 0..4 {
            d[i + 1] += d[i] >> 51;
            l[i] = d[i] as u64 & MASK;
        }
        l[4] = d[4] as u64 & MASK;
        let top = (d[4] >> 51) * 19 + u128::from(l[0]);
        l[0] = top as u64 & MASK;
        l[1] += (top >> 51) as u64;
        Self(l).carry()
    }

    fn square(self) -> Self {
        self.mul(self)
    }

    /// Raise to a little-endian exponent.
    fn pow(self, exponent: &[u8; 32]) -> Self {
        let mut result = Self::ONE;
        for bit in (0..256).rev() {
            result = result.square();
            if exponent[bit / 8] >> (bit % 8) & 1 != 0 {
                result = result.mul(self);
            }
        }
        result
    }

    fn invert(self) -> Self {
        // p - 2 = 2^255 - 21
        let mut exponent = [0xff; 32];
        exponent[0] = 0xeb;
        exponent[31] = 0x7f;
        self.pow(&exponent)
    }

    fn encode(self) -> [u8; 32] {
        let mut l = self.carry().carry().0;
        // Subtract p once if the value is at least p.
        let mut q = (l[0] + 19) >> 51;
        for limb in &l[1..] {
            q = (limb + q) >> 51;
        }
        l[0] += 19 * q;
        for i in 0..4 {
            l[i + 1] += l[i] >> 51;
            l[i] &= MASK;
        }
        l[4] &= MASK;
        let mut output = [0; 32];
        let mut accumulator = 0u128;
        let mut bits = 0;
        let mut index = 0;
        for limb in l {
            accumulator |= u128::from(limb) << bits;
            bits += 51;
            while bits >= 8 {
                output[index] = accumulator as u8;
                accumulator >>= 8;
                bits -= 8;
                index += 1;
            }
        }
        output[index] = accumulator as u8;
        output
    }

    /// Decode 255 bits, ignoring the top bit.
    fn decode(bytes: &[u8; 32]) -> Self {
        let load =
            |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
        Self([
            load(0) & MASK,
            (load(6) >> 3) & MASK,
            (load(12) >> 6) & MASK,
            (load(19) >> 1) & MASK,
            (load(24) >> 12) & MASK,
        ])
    }

    fn equals(self, other: Self) -> bool {
        self.encode() == other.encode()
    }

    fn is_zero(self) -> bool {
        self.encode() == [0; 32]
    }

    fn is_odd(self) -> bool {
        self.encode()[0] & 1 != 0
    }
}

/// Extended twisted Edwards coordinates with T = XY/Z.
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

struct Curve {
    d: Fe,
    d2: Fe,
    sqrt_minus_one: Fe,
}

impl Curve {
    fn new() -> Self {
        // d = -121665/121666 and sqrt(-1) = 2^((p-1)/4) (RFC 8032 section 5.1).
        let d = Fe::small(121_665).neg().mul(Fe::small(121_666).invert());
        let mut quarter = [0xff; 32];
        quarter[0] = 0xfb;
        quarter[31] = 0x1f;
        Self {
            d,
            d2: d.add(d),
            sqrt_minus_one: Fe::small(2).pow(&quarter),
        }
    }

    /// RFC 8032 section 5.1.3, refusing non-canonical encodings.
    fn decode(&self, bytes: &[u8; 32]) -> Result<Point> {
        let y = Fe::decode(bytes);
        let mut canonical = y.encode();
        canonical[31] |= bytes[31] & 0x80;
        if canonical != *bytes {
            return Err(Error::InvalidEncoding);
        }
        let sign = bytes[31] >> 7 != 0;
        let yy = y.square();
        let u = yy.sub(Fe::ONE);
        let v = self.d.mul(yy).add(Fe::ONE);
        let v3 = v.square().mul(v);
        // (p-5)/8 = 2^252 - 3
        let mut exponent = [0xff; 32];
        exponent[0] = 0xfd;
        exponent[31] = 0x0f;
        let mut x = u.mul(v3).mul(u.mul(v3.square()).mul(v).pow(&exponent));
        let check = v.mul(x.square());
        if !check.equals(u) {
            if !check.equals(u.neg()) {
                return Err(Error::InvalidEncoding);
            }
            x = x.mul(self.sqrt_minus_one);
        }
        if x.is_zero() && sign {
            return Err(Error::InvalidEncoding);
        }
        if x.is_odd() != sign {
            x = x.neg();
        }
        Ok(Point {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }

    fn base(&self) -> Result<Point> {
        // The base point has y = 4/5 and even x (RFC 8032 section 5.1).
        let mut encoded = [0x66; 32];
        encoded[0] = 0x58;
        self.decode(&encoded)
    }

    fn add(&self, p: &Point, q: &Point) -> Point {
        let a = p.y.sub(p.x).mul(q.y.sub(q.x));
        let b = p.y.add(p.x).mul(q.y.add(q.x));
        let c = p.t.mul(self.d2).mul(q.t);
        let d = p.z.mul(q.z);
        let d = d.add(d);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Point {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn double(&self, p: &Point) -> Point {
        let a = p.x.square();
        let b = p.y.square();
        let c = p.z.square();
        let c = c.add(c);
        let h = a.add(b);
        let e = h.sub(p.x.add(p.y).square());
        let g = a.sub(b);
        let f = c.add(g);
        Point {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn identity() -> Point {
        Point {
            x: Fe::ZERO,
            y: Fe::ONE,
            z: Fe::ONE,
            t: Fe::ZERO,
        }
    }

    /// Multiply by a little-endian scalar.
    fn multiply(&self, point: &Point, scalar: &[u8; 32]) -> Point {
        let mut result = Self::identity();
        for bit in (0..256).rev() {
            result = self.double(&result);
            if scalar[bit / 8] >> (bit % 8) & 1 != 0 {
                result = self.add(&result, point);
            }
        }
        result
    }

    fn is_small_order(&self, point: &Point) -> bool {
        let eight = self.double(&self.double(&self.double(point)));
        eight.x.is_zero() && eight.y.equals(eight.z)
    }
}

impl Point {
    fn encode(&self) -> [u8; 32] {
        let inverse = self.z.invert();
        let x = self.x.mul(inverse);
        let mut output = self.y.mul(inverse).encode();
        output[31] |= u8::from(x.is_odd()) << 7;
        output
    }

    fn equals(&self, other: &Self) -> bool {
        self.x.mul(other.z).equals(other.x.mul(self.z))
            && self.y.mul(other.z).equals(other.y.mul(self.z))
    }
}

/// The prime group order 2^252 + 27742317777372353535851937790883648493.
fn order() -> BigNat {
    BigNat::from_be(&[
        0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x14, 0xde, 0xf9, 0xde, 0xa2, 0xf7,
        0x9c, 0xd6, 0x58, 0x12, 0x63, 0x1a, 0x5c, 0xf5, 0xd3, 0xed,
    ])
}

fn number(little: &[u8]) -> BigNat {
    let mut big = little.to_vec();
    big.reverse();
    BigNat::from_be(&big)
}

fn scalar_bytes(value: &BigNat) -> Result<[u8; 32]> {
    let mut bytes: [u8; 32] = value
        .to_be_padded(32)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(Error::InvalidKey)?;
    bytes.reverse();
    Ok(bytes)
}

fn challenge(parts: &[&[u8]]) -> BigNat {
    number(&Hash::Sha512.digest(&parts.concat())).rem(&order())
}

struct Expanded {
    scalar: [u8; 32],
    prefix: Vec<u8>,
}

fn expand(seed: &[u8]) -> Result<Expanded> {
    if seed.len() != SEED_LEN {
        return Err(Error::InvalidKey);
    }
    let digest = Hash::Sha512.digest(seed);
    let mut scalar: [u8; 32] = digest[..32].try_into().map_err(|_| Error::InvalidKey)?;
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;
    Ok(Expanded {
        scalar,
        prefix: digest[32..].to_vec(),
    })
}

/// Derive the public key of a 32-byte seed.
pub fn public_key(seed: &[u8]) -> Result<[u8; PUBLIC_LEN]> {
    let curve = Curve::new();
    let expanded = expand(seed)?;
    Ok(curve.multiply(&curve.base()?, &expanded.scalar).encode())
}

/// Check that a public key is a canonical point outside the small subgroup.
pub fn validate_public_key(public: &[u8]) -> Result<()> {
    let bytes: [u8; 32] = public.try_into().map_err(|_| Error::InvalidKey)?;
    let curve = Curve::new();
    let point = curve.decode(&bytes).map_err(|_| Error::InvalidKey)?;
    if curve.is_small_order(&point) {
        return Err(Error::InvalidKey);
    }
    Ok(())
}

pub fn sign(seed: &[u8], message: &[u8]) -> Result<[u8; SIGNATURE_LEN]> {
    if message.len() > MAX_MESSAGE {
        return Err(Error::Limit);
    }
    let curve = Curve::new();
    let base = curve.base()?;
    let expanded = expand(seed)?;
    let public = curve.multiply(&base, &expanded.scalar).encode();
    let nonce = challenge(&[&expanded.prefix, message]);
    let r = curve.multiply(&base, &scalar_bytes(&nonce)?).encode();
    let k = challenge(&[&r, &public, message]);
    let s = k.mul(&number(&expanded.scalar)).add(&nonce).rem(&order());
    let mut signature = [0; SIGNATURE_LEN];
    signature[..32].copy_from_slice(&r);
    signature[32..].copy_from_slice(&scalar_bytes(&s)?);
    Ok(signature)
}

pub fn verify(public: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    if message.len() > MAX_MESSAGE {
        return Err(Error::Limit);
    }
    let public: [u8; 32] = public.try_into().map_err(|_| Error::InvalidKey)?;
    let signature: [u8; SIGNATURE_LEN] =
        signature.try_into().map_err(|_| Error::InvalidSignature)?;
    let r_bytes: [u8; 32] = signature[..32]
        .try_into()
        .map_err(|_| Error::InvalidSignature)?;
    let s_bytes: [u8; 32] = signature[32..]
        .try_into()
        .map_err(|_| Error::InvalidSignature)?;
    if number(&s_bytes) >= order() {
        return Err(Error::InvalidSignature);
    }
    let curve = Curve::new();
    let a = curve.decode(&public).map_err(|_| Error::InvalidKey)?;
    let r = curve
        .decode(&r_bytes)
        .map_err(|_| Error::InvalidSignature)?;
    if curve.is_small_order(&a) {
        return Err(Error::InvalidKey);
    }
    if curve.is_small_order(&r) {
        return Err(Error::InvalidSignature);
    }
    let k = scalar_bytes(&challenge(&[&r_bytes, &public, message]))?;
    let left = curve.multiply(&curve.base()?, &s_bytes);
    let right = curve.add(&r, &curve.multiply(&a, &k));
    if left.equals(&right) {
        Ok(())
    } else {
        Err(Error::InvalidSignature)
    }
}
