// SPDX-License-Identifier: GPL-3.0-or-later
//! NIST SP 800-186 short Weierstrass curves, FIPS 186-5 ECDSA, RFC 6979.
//! Private-key arithmetic is variable-time and intended for local synthetic research.
use crate::{
    Error, Result,
    bigint::{BigNat, Modulus},
    curve25519::x25519,
    hash::Hash,
    pkcs8::der::{Reader, integer, seq},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Curve {
    P256,
    P384,
    X25519,
}

impl Curve {
    pub const fn coordinate_len(self) -> usize {
        match self {
            Self::P256 | Self::X25519 => 32,
            Self::P384 => 48,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct EcKey {
    pub curve: Curve,
    pub private: Option<Vec<u8>>,
    pub public: Vec<u8>,
}

struct Parameters {
    field: Modulus,
    order: Modulus,
    b: BigNat,
    generator: Point,
    len: usize,
}

#[derive(Clone)]
struct Point {
    x: BigNat,
    y: BigNat,
    z: BigNat,
}

fn n(hex: &str) -> BigNat {
    let bytes: Vec<u8> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII constant"), 16)
                .expect("hex constant")
        })
        .collect();
    BigNat::from_be(&bytes)
}

impl Point {
    fn affine(x: BigNat, y: BigNat) -> Self {
        Self {
            x,
            y,
            z: BigNat::from_u64(1),
        }
    }
    fn infinity() -> Self {
        Self {
            x: BigNat::from_u64(0),
            y: BigNat::from_u64(1),
            z: BigNat::from_u64(0),
        }
    }
}

impl Parameters {
    fn new(curve: Curve) -> Result<Self> {
        let (p, order, b, gx, gy) = match curve {
            Curve::P256 => (
                "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
                "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
                "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
                "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
                "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
            ),
            Curve::P384 => (
                "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
                "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
                "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
                "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
                "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
            ),
            Curve::X25519 => return Err(Error::Unsupported),
        };
        Ok(Self {
            field: Modulus::new(n(p)),
            order: Modulus::new(n(order)),
            b: n(b),
            generator: Point::affine(n(gx), n(gy)),
            len: curve.coordinate_len(),
        })
    }

    fn decode(&self, public: &[u8]) -> Result<Point> {
        if public.len() != 1 + self.len * 2 || public[0] != 4 {
            return Err(Error::InvalidKey);
        }
        let x = BigNat::from_be(&public[1..1 + self.len]);
        let y = BigNat::from_be(&public[1 + self.len..]);
        let f = &self.field;
        if &x >= f.modulus() || &y >= f.modulus() {
            return Err(Error::InvalidKey);
        }
        let lhs = f.mul(&y, &y);
        let rhs = f.add(
            &f.sub(&f.mul(&x, &f.mul(&x, &x)), &f.mul(&BigNat::from_u64(3), &x)),
            &self.b,
        );
        if lhs != rhs {
            return Err(Error::InvalidKey);
        }
        // Both NIST curves have cofactor one, so every affine curve point has order n.
        Ok(Point::affine(x, y))
    }

    fn coordinates(&self, point: &Point) -> Result<(BigNat, BigNat)> {
        if point.z.is_zero() {
            return Err(Error::InvalidKey);
        }
        let f = &self.field;
        let inv = f.inv(&point.z);
        let inv2 = f.mul(&inv, &inv);
        Ok((f.mul(&point.x, &inv2), f.mul(&point.y, &f.mul(&inv2, &inv))))
    }

    fn encode(&self, point: &Point) -> Result<Vec<u8>> {
        let (x, y) = self.coordinates(point)?;
        let mut bytes = vec![4];
        bytes.extend(x.to_be_padded(self.len).ok_or(Error::InvalidKey)?);
        bytes.extend(y.to_be_padded(self.len).ok_or(Error::InvalidKey)?);
        Ok(bytes)
    }

    fn private(&self, bytes: &[u8]) -> Result<BigNat> {
        if bytes.len() != self.len {
            return Err(Error::InvalidKey);
        }
        let x = BigNat::from_be(bytes);
        if x.is_zero() || &x >= self.order.modulus() {
            return Err(Error::InvalidKey);
        }
        Ok(x)
    }

    // Jacobian doubling for a=-3. X=xZ², Y=yZ³.
    fn double(&self, point: &Point) -> Point {
        if point.z.is_zero() || point.y.is_zero() {
            return Point::infinity();
        }
        let f = &self.field;
        let xx = f.mul(&point.x, &point.x);
        let yy = f.mul(&point.y, &point.y);
        let yyyy = f.mul(&yy, &yy);
        let zz = f.mul(&point.z, &point.z);
        let s = f.mul(&BigNat::from_u64(4), &f.mul(&point.x, &yy));
        let m = f.mul(&BigNat::from_u64(3), &f.sub(&xx, &f.mul(&zz, &zz)));
        let x = f.sub(&f.mul(&m, &m), &f.add(&s, &s));
        let y = f.sub(
            &f.mul(&m, &f.sub(&s, &x)),
            &f.mul(&BigNat::from_u64(8), &yyyy),
        );
        let z = f.add(&f.mul(&point.y, &point.z), &f.mul(&point.y, &point.z));
        Point { x, y, z }
    }

    // Add projective points using the difference of their normalized numerators.
    fn add(&self, lhs: &Point, rhs: &Point) -> Point {
        if lhs.z.is_zero() {
            return rhs.clone();
        }
        if rhs.z.is_zero() {
            return lhs.clone();
        }
        let f = &self.field;
        let z1z1 = f.mul(&lhs.z, &lhs.z);
        let z2z2 = f.mul(&rhs.z, &rhs.z);
        let u1 = f.mul(&lhs.x, &z2z2);
        let u2 = f.mul(&rhs.x, &z1z1);
        let s1 = f.mul(&lhs.y, &f.mul(&rhs.z, &z2z2));
        let s2 = f.mul(&rhs.y, &f.mul(&lhs.z, &z1z1));
        if u1 == u2 {
            return if s1 == s2 {
                self.double(lhs)
            } else {
                Point::infinity()
            };
        }
        let h = f.sub(&u2, &u1);
        let r = f.sub(&s2, &s1);
        let h2 = f.mul(&h, &h);
        let h3 = f.mul(&h, &h2);
        let u1h2 = f.mul(&u1, &h2);
        let x = f.sub(&f.sub(&f.mul(&r, &r), &h3), &f.add(&u1h2, &u1h2));
        let y = f.sub(&f.mul(&r, &f.sub(&u1h2, &x)), &f.mul(&s1, &h3));
        let z = f.mul(&h, &f.mul(&lhs.z, &rhs.z));
        Point { x, y, z }
    }

    fn multiply(&self, point: &Point, scalar: &BigNat) -> Point {
        let mut output = Point::infinity();
        for i in (0..scalar.bits()).rev() {
            output = self.double(&output);
            if scalar.bit(i) {
                output = self.add(&output, point);
            }
        }
        output
    }

    fn digest_scalar(&self, digest: &[u8]) -> BigNat {
        BigNat::from_be(&digest[..digest.len().min(self.len)]).rem(self.order.modulus())
    }
}

impl EcKey {
    pub fn from_private(curve: Curve, private: &[u8]) -> Result<Self> {
        let public = if curve == Curve::X25519 {
            let mut base = [0; 32];
            base[0] = 9;
            x25519(private, &base)?
        } else {
            let params = Parameters::new(curve)?;
            let scalar = params.private(private)?;
            params.encode(&params.multiply(&params.generator, &scalar))?
        };
        Ok(Self {
            curve,
            private: Some(private.to_vec()),
            public,
        })
    }

    pub fn from_public(curve: Curve, public: &[u8]) -> Result<Self> {
        if curve == Curve::X25519 {
            if public.len() != 32 || public.iter().all(|&byte| byte == 0) {
                return Err(Error::InvalidKey);
            }
        } else {
            Parameters::new(curve)?.decode(public)?;
        }
        Ok(Self {
            curve,
            private: None,
            public: public.to_vec(),
        })
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(private) = &self.private {
            if Self::from_private(self.curve, private)?.public != self.public {
                return Err(Error::InvalidKey);
            }
        } else {
            Self::from_public(self.curve, &self.public)?;
        }
        Ok(())
    }

    pub fn generate(curve: Curve, mut random: impl FnMut(&mut [u8]) -> Result<()>) -> Result<Self> {
        let mut private = vec![0; curve.coordinate_len()];
        for _ in 0..128 {
            random(&mut private)?;
            match Self::from_private(curve, &private) {
                Ok(key) => return Ok(key),
                Err(Error::InvalidKey) => {}
                Err(e) => return Err(e),
            }
        }
        Err(Error::Entropy)
    }

    pub fn agree(&self, peer: &Self) -> Result<Vec<u8>> {
        if self.curve != peer.curve {
            return Err(Error::InvalidKey);
        }
        let private = self.private.as_ref().ok_or(Error::InvalidKey)?;
        if self.curve == Curve::X25519 {
            return x25519(private, &peer.public);
        }
        let p = Parameters::new(self.curve)?;
        let point = p.decode(&peer.public)?;
        let scalar = p.private(private)?;
        let (x, _) = p.coordinates(&p.multiply(&point, &scalar))?;
        x.to_be_padded(p.len).ok_or(Error::InvalidKey)
    }

    /// RFC 6979 deterministic signing, outputting fixed-width r || s.
    pub fn sign_digest(&self, hash: Hash, digest: &[u8]) -> Result<Vec<u8>> {
        if digest.len() != hash.len() {
            return Err(Error::InvalidInput);
        }
        let p = Parameters::new(self.curve)?;
        let private = self.private.as_ref().ok_or(Error::InvalidKey)?;
        let d = p.private(private)?;
        let z = p.digest_scalar(digest);
        let mut k = vec![0; hash.len()];
        let mut v = vec![1; hash.len()];
        let z_bytes = z.to_be_padded(p.len).ok_or(Error::InvalidInput)?;
        for step in [0, 1] {
            let mut input = v.clone();
            input.push(step);
            input.extend(private);
            input.extend(&z_bytes);
            k = hash.hmac(&k, &input);
            v = hash.hmac(&k, &v);
        }
        for _ in 0..128 {
            let mut t = Vec::with_capacity(p.len + hash.len());
            while t.len() < p.len {
                v = hash.hmac(&k, &v);
                t.extend(&v);
            }
            let nonce = BigNat::from_be(&t[..p.len]);
            let order = &p.order;
            if !nonce.is_zero() && &nonce < order.modulus() {
                let (x, _) = p.coordinates(&p.multiply(&p.generator, &nonce))?;
                let r = x.rem(order.modulus());
                let s = order.mul(&order.inv(&nonce), &order.add(&z, &order.mul(&r, &d)));
                if !r.is_zero() && !s.is_zero() {
                    let mut signature = r.to_be_padded(p.len).ok_or(Error::InvalidSignature)?;
                    signature.extend(s.to_be_padded(p.len).ok_or(Error::InvalidSignature)?);
                    return Ok(signature);
                }
            }
            let mut input = v.clone();
            input.push(0);
            k = hash.hmac(&k, &input);
            v = hash.hmac(&k, &v);
        }
        Err(Error::InvalidSignature)
    }

    pub fn verify_digest(&self, digest: &[u8], signature: &[u8]) -> Result<bool> {
        let p = Parameters::new(self.curve)?;
        if digest.is_empty() || digest.len() > 64 || signature.len() != 2 * p.len {
            return Ok(false);
        }
        let q = p.decode(&self.public)?;
        let r = BigNat::from_be(&signature[..p.len]);
        let s = BigNat::from_be(&signature[p.len..]);
        let order = &p.order;
        if r.is_zero() || s.is_zero() || &r >= order.modulus() || &s >= order.modulus() {
            return Ok(false);
        }
        let inverse = order.inv(&s);
        let u1 = order.mul(&p.digest_scalar(digest), &inverse);
        let u2 = order.mul(&r, &inverse);
        let point = p.add(&p.multiply(&p.generator, &u1), &p.multiply(&q, &u2));
        if point.z.is_zero() {
            return Ok(false);
        }
        let (x, _) = p.coordinates(&point)?;
        Ok(x.rem(order.modulus()) == r)
    }
}

/// Convert a DER `ECDSA-Sig-Value` to the fixed-width `r || s` form, refusing
/// every non-canonical length, tag or integer encoding and trailing data.
pub fn signature_from_der(curve: Curve, signature: &[u8]) -> Result<Vec<u8>> {
    if curve == Curve::X25519 {
        return Err(Error::Unsupported);
    }
    let len = curve.coordinate_len();
    let mut outer = Reader::new(signature);
    let mut pair = Reader::new(outer.read(0x30)?);
    outer.finish()?;
    let mut fixed = Vec::with_capacity(2 * len);
    for _ in 0..2 {
        let value = pair.uint()?;
        let padding = len
            .checked_sub(value.len())
            .ok_or(Error::InvalidSignature)?;
        fixed.resize(fixed.len() + padding, 0);
        fixed.extend_from_slice(value);
    }
    pair.finish()?;
    Ok(fixed)
}

/// Encode a fixed-width `r || s` signature as DER.
pub fn signature_to_der(curve: Curve, signature: &[u8]) -> Result<Vec<u8>> {
    let len = curve.coordinate_len();
    if curve == Curve::X25519 || signature.len() != 2 * len {
        return Err(Error::InvalidSignature);
    }
    let mut pair = integer(&signature[..len]);
    pair.extend(integer(&signature[len..]));
    Ok(seq(&pair))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(s: &str) -> Vec<u8> {
        n(s).to_be_padded(s.len() / 2).unwrap()
    }
    #[test]
    fn rfc6979_p256_sha256_sample() {
        let key = EcKey::from_private(
            Curve::P256,
            &hex("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721"),
        )
        .unwrap();
        assert_eq!(
            key.public,
            hex(concat!(
                "04",
                "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6",
                "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"
            ))
        );
        let hash = Hash::Sha256;
        let digest = hash.digest(b"sample");
        let signature = key.sign_digest(hash, &digest).unwrap();
        assert_eq!(
            signature,
            hex(concat!(
                "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
                "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"
            ))
        );
        let public = EcKey::from_public(Curve::P256, &key.public).unwrap();
        assert!(public.verify_digest(&digest, &signature).unwrap());
        assert!(
            !public
                .verify_digest(&hash.digest(b"other"), &signature)
                .unwrap()
        );
        assert!(EcKey::from_public(Curve::P256, &[0; 65]).is_err());
        assert!(EcKey::from_private(Curve::P256, &[0; 32]).is_err());
    }
    #[test]
    fn rfc6979_p384_sha384_sample() {
        let key = EcKey::from_private(
            Curve::P384,
            &hex(concat!(
                "6b9d3dad2e1b8c1c05b19875b6659f4de23c3b667bf297ba9aa47740787137d8",
                "96d5724e4c70a825f872c9ea60d2edf5"
            )),
        )
        .unwrap();
        assert_eq!(
            key.public,
            hex(concat!(
                "04",
                "ec3a4e415b4e19a4568618029f427fa5da9a8bc4ae92e02e06aae5286b300c64",
                "def8f0ea9055866064a254515480bc13",
                "8015d9b72d7d57244ea8ef9ac0c621896708a59367f9dfb9f54ca84b3f1c9db1",
                "288b231c3ae0d4fe7344fd2533264720"
            ))
        );
        let hash = Hash::Sha384;
        let digest = hash.digest(b"sample");
        let signature = key.sign_digest(hash, &digest).unwrap();
        assert_eq!(
            signature,
            hex(concat!(
                "94edbb92a5ecb8aad4736e56c691916b3f88140666ce9fa73d64c4ea95ad133c",
                "81a648152e44acf96e36dd1e80fabe46",
                "99ef4aeb15f178cea1fe40db2603138f130e740a19624526203b6351d0a3a94f",
                "a329c145786e679e7b82c71a38628ac8"
            ))
        );
        assert!(
            EcKey::from_public(Curve::P384, &key.public)
                .unwrap()
                .verify_digest(&digest, &signature)
                .unwrap()
        );
    }
    #[test]
    fn p384_generator_and_agreement() {
        let mut one = [0; 48];
        one[47] = 1;
        let key = EcKey::from_private(Curve::P384, &one).unwrap();
        assert_eq!(
            key.public,
            hex(concat!(
                "04",
                "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
                "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f"
            ))
        );
        let mut two = one;
        two[47] = 2;
        let peer = EcKey::from_private(Curve::P384, &two).unwrap();
        let expected_x = hex(
            "08d999057ba3d2d969260045c55b97f089025959a6f434d651d207d19fb96e9e4fe0e86ebe0e64f85b96a9c75295df61",
        );
        assert_eq!(key.agree(&peer).unwrap(), expected_x);
        assert_eq!(peer.agree(&key).unwrap(), expected_x);
    }
    #[test]
    fn rfc7748_x25519_diffie_hellman() {
        let alice = EcKey::from_private(
            Curve::X25519,
            &hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"),
        )
        .unwrap();
        let bob = EcKey::from_private(
            Curve::X25519,
            &hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb"),
        )
        .unwrap();
        assert_eq!(
            alice.public,
            hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        );
        assert_eq!(
            bob.public,
            hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
        );
        let shared = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(alice.agree(&bob).unwrap(), shared);
        assert_eq!(bob.agree(&alice).unwrap(), shared);
        let mut low = [0; 32];
        low[0] = 1;
        assert!(
            alice
                .agree(&EcKey::from_public(Curve::X25519, &low).unwrap())
                .is_err()
        );
    }
}
