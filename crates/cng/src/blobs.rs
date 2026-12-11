//! Public Microsoft BCrypt RSA and named-curve ECC key blob layouts.
use crate::{Algorithm, Curve, EcKey, Error, Key, Result, RsaKey, bigint::BigNat, rsa::RsaPrivate};

fn word(bytes: &[u8], index: usize) -> Result<u32> {
    let start = index * 4;
    Ok(u32::from_le_bytes(
        bytes
            .get(start..start + 4)
            .ok_or(Error::InvalidEncoding)?
            .try_into()
            .unwrap(),
    ))
}
fn push_word(data: &mut Vec<u8>, word: u32) {
    data.extend(word.to_le_bytes());
}
fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let value = data.get(..len).ok_or(Error::InvalidEncoding)?;
    *data = &data[len..];
    Ok(value)
}
fn canonical(value: &[u8]) -> Vec<u8> {
    BigNat::from_be(value).to_be()
}
fn padded(out: &mut Vec<u8>, value: &[u8], len: usize) -> Result<()> {
    out.extend(
        BigNat::from_be(value)
            .to_be_padded(len)
            .ok_or(Error::InvalidKey)?,
    );
    Ok(())
}
const RSA1: u32 = u32::from_le_bytes(*b"RSA1");
const RSA2: u32 = u32::from_le_bytes(*b"RSA2");
const RSA3: u32 = u32::from_le_bytes(*b"RSA3");
fn rsa_kind(kind: &str, magic: u32) -> bool {
    matches!(
        (kind, magic),
        ("RSAPUBLICBLOB" | "PUBLICBLOB", RSA1)
            | ("RSAPRIVATEBLOB" | "PRIVATEBLOB", RSA2)
            | ("RSAFULLPRIVATEBLOB" | "PRIVATEBLOB", RSA3)
    )
}
fn import_rsa(kind: &str, bytes: &[u8], magic: u32) -> Result<Key> {
    if !rsa_kind(kind, magic) {
        return Err(Error::InvalidEncoding);
    }
    let bits = word(bytes, 1)? as usize;
    let el = word(bytes, 2)? as usize;
    let nl = word(bytes, 3)? as usize;
    let pl = word(bytes, 4)? as usize;
    let ql = word(bytes, 5)? as usize;
    if !matches!(bits, 2048 | 3072)
        || nl != bits / 8
        || !(1..=4).contains(&el)
        || if magic == RSA1 {
            pl != 0 || ql != 0
        } else {
            pl != nl / 2 || ql != pl
        }
    {
        return Err(Error::InvalidEncoding);
    }
    let mut body = &bytes[24..];
    let e = canonical(take(&mut body, el)?);
    let n = canonical(take(&mut body, nl)?);
    let key = if magic == RSA1 {
        RsaKey {
            n,
            e,
            private: None,
        }
    } else {
        let p = canonical(take(&mut body, pl)?);
        let q = canonical(take(&mut body, ql)?);
        if magic == RSA2 {
            let calculated = RsaKey::from_primes(&e, &p, &q)?;
            if calculated.n != n {
                return Err(Error::InvalidKey);
            }
            calculated
        } else {
            let dp = canonical(take(&mut body, pl)?);
            let dq = canonical(take(&mut body, ql)?);
            let iq = canonical(take(&mut body, pl)?);
            let d = canonical(take(&mut body, nl)?);
            RsaKey {
                n,
                e,
                private: Some(RsaPrivate {
                    d,
                    p,
                    q,
                    dp,
                    dq,
                    iq,
                }),
            }
        }
    };
    if !body.is_empty() {
        return Err(Error::InvalidEncoding);
    }
    key.validate_import()?;
    Ok(Key::Rsa(key))
}
fn export_rsa(kind: &str, key: &RsaKey) -> Result<Vec<u8>> {
    key.validate()?;
    let magic = match kind {
        "RSAPUBLICBLOB" | "PUBLICBLOB" => RSA1,
        "RSAPRIVATEBLOB" => RSA2,
        "RSAFULLPRIVATEBLOB" | "PRIVATEBLOB" => RSA3,
        _ => return Err(Error::Unsupported),
    };
    let nl = key.n.len();
    let pl = if magic == RSA1 { 0 } else { nl / 2 };
    let mut out = Vec::new();
    for word in [
        magic,
        (nl * 8) as u32,
        key.e.len() as u32,
        nl as u32,
        pl as u32,
        pl as u32,
    ] {
        push_word(&mut out, word);
    }
    out.extend(&key.e);
    out.extend(&key.n);
    if magic != RSA1 {
        let private = key.private.as_ref().ok_or(Error::InvalidKey)?;
        padded(&mut out, &private.p, pl)?;
        padded(&mut out, &private.q, pl)?;
        if magic == RSA3 {
            padded(&mut out, &private.dp, pl)?;
            padded(&mut out, &private.dq, pl)?;
            padded(&mut out, &private.iq, pl)?;
            padded(&mut out, &private.d, nl)?;
        }
    }
    Ok(out)
}

fn ecc_magic(a: Algorithm, private: bool) -> Result<u32> {
    let magic = match (a, private) {
        (Algorithm::EcdhP256, false) => *b"ECK1",
        (Algorithm::EcdhP256, true) => *b"ECK2",
        (Algorithm::EcdhP384, false) => *b"ECK3",
        (Algorithm::EcdhP384, true) => *b"ECK4",
        (Algorithm::EcdsaP256, false) => *b"ECS1",
        (Algorithm::EcdsaP256, true) => *b"ECS2",
        (Algorithm::EcdsaP384, false) => *b"ECS3",
        (Algorithm::EcdsaP384, true) => *b"ECS4",
        _ => return Err(Error::Unsupported),
    };
    Ok(u32::from_le_bytes(magic))
}
fn ecc_profile(a: Algorithm) -> Result<(Curve, usize)> {
    match a {
        Algorithm::EcdhP256 | Algorithm::EcdsaP256 => Ok((Curve::P256, 32)),
        Algorithm::EcdhP384 | Algorithm::EcdsaP384 => Ok((Curve::P384, 48)),
        _ => Err(Error::Unsupported),
    }
}
fn ecc_kind(kind: &str, private: bool) -> bool {
    matches!(
        (kind, private),
        ("ECCPUBLICBLOB" | "PUBLICBLOB", false) | ("ECCPRIVATEBLOB" | "PRIVATEBLOB", true)
    )
}
fn import_ecc(kind: &str, bytes: &[u8], magic: u32) -> Result<(Algorithm, Key)> {
    for algorithm in [
        Algorithm::EcdsaP256,
        Algorithm::EcdsaP384,
        Algorithm::EcdhP256,
        Algorithm::EcdhP384,
    ] {
        for private in [false, true] {
            if ecc_magic(algorithm, private)? != magic {
                continue;
            }
            let (curve, len) = ecc_profile(algorithm)?;
            if !ecc_kind(kind, private)
                || word(bytes, 1)? as usize != len
                || bytes.len() != 8 + len * if private { 3 } else { 2 }
            {
                return Err(Error::InvalidEncoding);
            }
            let mut public = vec![4];
            public.extend(&bytes[8..8 + 2 * len]);
            let key = EcKey {
                curve,
                public,
                private: private.then(|| bytes[8 + 2 * len..].to_vec()),
            };
            key.validate()?;
            return Ok((algorithm, Key::Ec(key)));
        }
    }
    Err(Error::Unsupported)
}
pub fn import_blob(kind: &str, bytes: &[u8]) -> Result<(Algorithm, Key)> {
    let magic = word(bytes, 0)?;
    if matches!(magic, RSA1 | RSA2 | RSA3) {
        Ok((Algorithm::Rsa, import_rsa(kind, bytes, magic)?))
    } else {
        import_ecc(kind, bytes, magic)
    }
}
pub fn export_blob(kind: &str, algorithm: Algorithm, key: &Key) -> Result<Vec<u8>> {
    match key {
        Key::Rsa(key) if algorithm == Algorithm::Rsa => export_rsa(kind, key),
        Key::Ec(key) => {
            key.validate()?;
            let (curve, len) = ecc_profile(algorithm)?;
            if curve != key.curve {
                return Err(Error::InvalidKey);
            }
            let private = match kind {
                "ECCPUBLICBLOB" | "PUBLICBLOB" => false,
                "ECCPRIVATEBLOB" | "PRIVATEBLOB" => true,
                _ => return Err(Error::Unsupported),
            };
            let mut out = Vec::new();
            push_word(&mut out, ecc_magic(algorithm, private)?);
            push_word(&mut out, len as u32);
            out.extend(&key.public[1..]);
            if private {
                padded(
                    &mut out,
                    key.private.as_ref().ok_or(Error::InvalidKey)?,
                    len,
                )?;
            }
            Ok(out)
        }
        _ => Err(Error::InvalidKey),
    }
}
