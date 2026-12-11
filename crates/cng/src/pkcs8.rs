//! Strict DER subset for RFC 5208 PrivateKeyInfo and SubjectPublicKeyInfo.
use crate::{Algorithm, Curve, EcKey, Error, Key, Result, RsaKey, rsa::RsaPrivate};

pub mod der {
    use crate::{Error, Result};
    pub struct Reader<'a> {
        bytes: &'a [u8],
    }
    impl<'a> Reader<'a> {
        pub fn new(bytes: &'a [u8]) -> Self {
            Self { bytes }
        }
        pub fn empty(&self) -> bool {
            self.bytes.is_empty()
        }
        pub fn finish(&self) -> Result<()> {
            if self.empty() {
                Ok(())
            } else {
                Err(Error::InvalidEncoding)
            }
        }
        pub fn any(&mut self) -> Result<(u8, &'a [u8])> {
            let (&tag, rest) = self.bytes.split_first().ok_or(Error::InvalidEncoding)?;
            if tag & 31 == 31 {
                return Err(Error::InvalidEncoding);
            }
            let (&first, mut rest) = rest.split_first().ok_or(Error::InvalidEncoding)?;
            let len = if first & 128 == 0 {
                usize::from(first)
            } else {
                let count = usize::from(first & 127);
                if count == 0 || count > 4 || rest.len() < count || rest[0] == 0 {
                    return Err(Error::InvalidEncoding);
                }
                let len = rest[..count]
                    .iter()
                    .fold(0usize, |v, b| (v << 8) | usize::from(*b));
                rest = &rest[count..];
                if len < 128 {
                    return Err(Error::InvalidEncoding);
                }
                len
            };
            let value = rest.get(..len).ok_or(Error::InvalidEncoding)?;
            self.bytes = &rest[len..];
            Ok((tag, value))
        }
        pub fn read(&mut self, expected: u8) -> Result<&'a [u8]> {
            let (tag, value) = self.any()?;
            if tag == expected {
                Ok(value)
            } else {
                Err(Error::InvalidEncoding)
            }
        }
        pub fn uint(&mut self) -> Result<&'a [u8]> {
            let x = self.read(2)?;
            if x.is_empty() || x[0] & 128 != 0 || x.len() > 1 && x[0] == 0 && x[1] & 128 == 0 {
                return Err(Error::InvalidEncoding);
            }
            Ok(if x.len() > 1 && x[0] == 0 { &x[1..] } else { x })
        }
    }
    pub fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if value.len() < 128 {
            out.push(value.len() as u8);
        } else {
            let bytes = value.len().to_be_bytes();
            let start = bytes.iter().position(|v| *v != 0).unwrap();
            out.push(128 | (bytes.len() - start) as u8);
            out.extend(&bytes[start..]);
        }
        out.extend(value);
        out
    }
    pub fn seq(value: &[u8]) -> Vec<u8> {
        tlv(0x30, value)
    }
    pub fn integer(value: &[u8]) -> Vec<u8> {
        let value = &value[value.iter().take_while(|v| **v == 0).count()..];
        if value.is_empty() {
            tlv(2, &[0])
        } else if value[0] & 128 != 0 {
            let mut positive = vec![0];
            positive.extend(value);
            tlv(2, &positive)
        } else {
            tlv(2, value)
        }
    }
    pub fn oid(value: &[u8]) -> Vec<u8> {
        tlv(6, value)
    }
}
use der::*;
const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const P384: &[u8] = &[0x2b, 0x81, 4, 0, 0x22];
const X25519: &[u8] = &[0x2b, 0x65, 0x6e];

fn algorithm(key: &Key) -> Vec<u8> {
    let mut data = Vec::new();
    match key {
        Key::Rsa(_) => {
            data.extend(oid(RSA));
            data.extend(tlv(5, &[]));
        }
        Key::Ec(key) => match key.curve {
            Curve::P256 => {
                data.extend(oid(EC));
                data.extend(oid(P256));
            }
            Curve::P384 => {
                data.extend(oid(EC));
                data.extend(oid(P384));
            }
            Curve::X25519 => data.extend(oid(X25519)),
        },
    }
    seq(&data)
}
fn parse_algorithm(data: &[u8]) -> Result<Algorithm> {
    let mut r = Reader::new(data);
    let a = match r.read(6)? {
        RSA => {
            if !r.read(5)?.is_empty() {
                return Err(Error::InvalidEncoding);
            }
            Algorithm::Rsa
        }
        EC => match r.read(6)? {
            P256 => Algorithm::EcdsaP256,
            P384 => Algorithm::EcdsaP384,
            _ => return Err(Error::Unsupported),
        },
        X25519 => Algorithm::X25519,
        _ => return Err(Error::Unsupported),
    };
    r.finish()?;
    Ok(a)
}
fn wrap_key(key: &Key, body: Vec<u8>, private: bool) -> Vec<u8> {
    let mut data = Vec::new();
    if private {
        data.extend(integer(&[0]));
    }
    data.extend(algorithm(key));
    data.extend(if private {
        tlv(4, &body)
    } else {
        let mut bitstring = vec![0];
        bitstring.extend(body);
        tlv(3, &bitstring)
    });
    seq(&data)
}
pub fn export_spki(key: &Key) -> Result<Vec<u8>> {
    let body = match key {
        Key::Rsa(k) => {
            k.validate()?;
            seq(&[integer(&k.n), integer(&k.e)].concat())
        }
        Key::Ec(k) => {
            k.validate()?;
            k.public.clone()
        }
    };
    Ok(wrap_key(key, body, false))
}
pub fn export_pkcs8(key: &Key) -> Result<Vec<u8>> {
    let body = match key {
        Key::Rsa(k) => {
            k.validate()?;
            let p = k.private.as_ref().ok_or(Error::InvalidKey)?;
            let mut body = integer(&[0]);
            for v in [&k.n, &k.e, &p.d, &p.p, &p.q, &p.dp, &p.dq, &p.iq] {
                body.extend(integer(v));
            }
            seq(&body)
        }
        Key::Ec(k) => {
            k.validate()?;
            let p = k.private.as_ref().ok_or(Error::InvalidKey)?;
            if k.curve == Curve::X25519 {
                tlv(4, p)
            } else {
                let mut inner = integer(&[1]);
                inner.extend(tlv(4, p));
                let mut bits = vec![0];
                bits.extend(&k.public);
                inner.extend(tlv(0xa1, &tlv(3, &bits)));
                seq(&inner)
            }
        }
    };
    Ok(wrap_key(key, body, true))
}
fn unwrap_key(data: &[u8], private: bool) -> Result<(Algorithm, &[u8])> {
    if data.len() > 8192 {
        return Err(Error::Limit);
    }
    let mut outer = Reader::new(data);
    let mut inner = Reader::new(outer.read(0x30)?);
    outer.finish()?;
    if private && inner.uint()? != [0] {
        return Err(Error::InvalidEncoding);
    }
    let algorithm = parse_algorithm(inner.read(0x30)?)?;
    let body = inner.read(if private { 4 } else { 3 })?;
    inner.finish()?;
    if private {
        Ok((algorithm, body))
    } else if body.first() == Some(&0) {
        Ok((algorithm, &body[1..]))
    } else {
        Err(Error::InvalidEncoding)
    }
}
fn curve(a: Algorithm) -> Result<Curve> {
    match a {
        Algorithm::EcdsaP256 => Ok(Curve::P256),
        Algorithm::EcdsaP384 => Ok(Curve::P384),
        Algorithm::X25519 => Ok(Curve::X25519),
        _ => Err(Error::Unsupported),
    }
}
pub fn import_spki(data: &[u8]) -> Result<Key> {
    let (a, body) = unwrap_key(data, false)?;
    if a == Algorithm::Rsa {
        let mut outer = Reader::new(body);
        let mut inner = Reader::new(outer.read(0x30)?);
        outer.finish()?;
        let key = RsaKey {
            n: inner.uint()?.to_vec(),
            e: inner.uint()?.to_vec(),
            private: None,
        };
        inner.finish()?;
        key.validate_import()?;
        Ok(Key::Rsa(key))
    } else {
        let key = EcKey {
            curve: curve(a)?,
            public: body.to_vec(),
            private: None,
        };
        key.validate()?;
        Ok(Key::Ec(key))
    }
}
pub fn import_pkcs8(data: &[u8]) -> Result<Key> {
    let (a, body) = unwrap_key(data, true)?;
    if a == Algorithm::Rsa {
        let mut outer = Reader::new(body);
        let mut inner = Reader::new(outer.read(0x30)?);
        outer.finish()?;
        if inner.uint()? != [0] {
            return Err(Error::InvalidEncoding);
        }
        let key = RsaKey {
            n: inner.uint()?.to_vec(),
            e: inner.uint()?.to_vec(),
            private: Some(RsaPrivate {
                d: inner.uint()?.to_vec(),
                p: inner.uint()?.to_vec(),
                q: inner.uint()?.to_vec(),
                dp: inner.uint()?.to_vec(),
                dq: inner.uint()?.to_vec(),
                iq: inner.uint()?.to_vec(),
            }),
        };
        inner.finish()?;
        key.validate_import()?;
        Ok(Key::Rsa(key))
    } else if a == Algorithm::X25519 {
        let mut reader = Reader::new(body);
        let p = reader.read(4)?;
        reader.finish()?;
        Ok(Key::Ec(EcKey::from_private(Curve::X25519, p)?))
    } else {
        let curve = curve(a)?;
        let mut outer = Reader::new(body);
        let mut inner = Reader::new(outer.read(0x30)?);
        outer.finish()?;
        if inner.uint()? != [1] {
            return Err(Error::InvalidEncoding);
        }
        let p = inner.read(4)?;
        let key = EcKey::from_private(curve, p)?;
        if !inner.empty() {
            let (tag, value) = inner.any()?;
            if tag == 0xa0 {
                let mut parameters = Reader::new(value);
                let expected = if curve == Curve::P256 { P256 } else { P384 };
                if parameters.read(6)? != expected {
                    return Err(Error::InvalidEncoding);
                }
                parameters.finish()?;
                if !inner.empty() {
                    let (tag, value) = inner.any()?;
                    check_ec_point(tag, value, &key)?;
                }
            } else {
                check_ec_point(tag, value, &key)?;
            }
        }
        inner.finish()?;
        Ok(Key::Ec(key))
    }
}
fn check_ec_point(tag: u8, value: &[u8], key: &EcKey) -> Result<()> {
    if tag != 0xa1 {
        return Err(Error::InvalidEncoding);
    }
    let mut bits = Reader::new(value);
    let point = bits.read(3)?;
    bits.finish()?;
    if point.first() != Some(&0) || point[1..] != key.public {
        return Err(Error::InvalidKey);
    }
    Ok(())
}
