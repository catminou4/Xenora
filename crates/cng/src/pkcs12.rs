// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 7292 password-integrity PFX and RFC 8018 PBES2 encrypted private keys.
//! Definite-length DER; bounded password, iteration, object and bag counts.
use crate::{Error, Result, aes, hash::Hash, kdf};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_BAGS: usize = 64;
const MAX_ITERATIONS: u32 = 100_000;

const DATA: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 7, 1];
const ENCRYPTED_DATA: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 7, 6];
const KEY_BAG: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 12, 10, 1, 1];
const SHROUDED_BAG: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 12, 10, 1, 2];
const CERT_BAG: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 12, 10, 1, 3];
const X509_CERT: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 9, 22, 1];
const FRIENDLY_NAME: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 9, 20];
const LOCAL_KEY_ID: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 9, 21];
const PBE_SHA1_3DES: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 12, 1, 3];
const PBES2: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 5, 13];
const PBKDF2: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 5, 12];
const HMAC_SHA1: &[u8] = &[42, 134, 72, 134, 247, 13, 2, 7];
const HMAC_SHA256: &[u8] = &[42, 134, 72, 134, 247, 13, 2, 9];
const SHA1: &[u8] = &[43, 14, 3, 2, 26];
const SHA256: &[u8] = &[96, 134, 72, 1, 101, 3, 4, 2, 1];
const AES128_CBC: &[u8] = &[96, 134, 72, 1, 101, 3, 4, 1, 2];
const AES192_CBC: &[u8] = &[96, 134, 72, 1, 101, 3, 4, 1, 22];
const AES256_CBC: &[u8] = &[96, 134, 72, 1, 101, 3, 4, 1, 42];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Attributes {
    pub friendly_name: Option<String>,
    pub local_key_id: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Bag {
    PrivateKey {
        pkcs8: Vec<u8>,
        attributes: Attributes,
    },
    Certificate {
        der: Vec<u8>,
        attributes: Attributes,
    },
}

impl Drop for Bag {
    fn drop(&mut self) {
        if let Self::PrivateKey { pkcs8, .. } = self {
            pkcs8.fill(0);
        }
    }
}

pub struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
    pub fn empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }
    pub fn finish(self) -> Result<()> {
        if self.empty() {
            Ok(())
        } else {
            Err(Error::InvalidEncoding)
        }
    }
    pub fn read(&mut self, tag: u8) -> Result<&'a [u8]> {
        if self.peek() != Some(tag) {
            return Err(Error::InvalidEncoding);
        }
        let first = *self.0.get(1).ok_or(Error::InvalidEncoding)?;
        let (head, size) = if first < 128 {
            (2, usize::from(first))
        } else {
            let count = usize::from(first & 127);
            if count == 0 || count > 4 {
                return Err(Error::InvalidEncoding);
            }
            let digits = self.0.get(2..2 + count).ok_or(Error::InvalidEncoding)?;
            if digits[0] == 0 {
                return Err(Error::InvalidEncoding);
            }
            let size = digits.iter().try_fold(0usize, |n, byte| {
                n.checked_mul(256)
                    .and_then(|n| n.checked_add(usize::from(*byte)))
                    .ok_or(Error::Limit)
            })?;
            if size < 128 {
                return Err(Error::InvalidEncoding);
            }
            (2 + count, size)
        };
        let end = head.checked_add(size).ok_or(Error::Limit)?;
        let value = self.0.get(head..end).ok_or(Error::InvalidEncoding)?;
        self.0 = &self.0[end..];
        Ok(value)
    }
    pub fn encoded(&mut self, tag: u8) -> Result<&'a [u8]> {
        let original = self.0;
        self.read(tag)?;
        Ok(&original[..original.len() - self.0.len()])
    }
    pub fn sequence(&mut self) -> Result<Self> {
        Ok(Self(self.read(0x30)?))
    }
    pub fn integer(&mut self) -> Result<u32> {
        let bytes = self.read(2)?;
        if bytes.is_empty()
            || bytes[0] & 128 != 0
            || bytes.len() > 5
            || (bytes.len() > 1 && bytes[0] == 0 && bytes[1] & 128 == 0)
        {
            return Err(Error::InvalidEncoding);
        }
        bytes.iter().try_fold(0u32, |n, byte| {
            n.checked_mul(256)
                .and_then(|n| n.checked_add(u32::from(*byte)))
                .ok_or(Error::Limit)
        })
    }
}

pub fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if value.len() < 128 {
        out.push(value.len() as u8);
    } else {
        let bytes = value.len().to_be_bytes();
        let index = bytes.iter().position(|x| *x != 0).unwrap();
        out.push(128 | (bytes.len() - index) as u8);
        out.extend_from_slice(&bytes[index..]);
    }
    out.extend_from_slice(value);
    out
}

pub fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}
pub fn integer(value: u32) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let start = bytes.iter().position(|byte| *byte != 0).unwrap_or(3);
    unsigned_integer(&bytes[start..])
}
pub fn unsigned_integer(bytes: &[u8]) -> Vec<u8> {
    let start = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len().saturating_sub(1));
    let bytes = &bytes[start..];
    let mut value = Vec::new();
    if bytes.is_empty() || bytes[0] & 128 != 0 {
        value.push(0);
    }
    value.extend_from_slice(bytes);
    tlv(2, &value)
}

fn oid(oid: &[u8]) -> Vec<u8> {
    tlv(6, oid)
}
fn algorithm(id: &[u8], params: Vec<u8>) -> Vec<u8> {
    sequence(&[oid(id), params])
}
fn data_content(bytes: &[u8]) -> Vec<u8> {
    sequence(&[oid(DATA), tlv(0xa0, &tlv(4, bytes))])
}

fn decode_content(data: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut reader = Der::new(data);
    let mut content = reader.sequence()?;
    reader.finish()?;
    let id = content.read(6)?;
    let value = content.read(0xa0)?;
    content.finish()?;
    let mut wrapper = Der::new(value);
    let output = match id {
        DATA => wrapper.read(4)?.to_vec(),
        ENCRYPTED_DATA => {
            let mut encrypted = wrapper.sequence()?;
            if encrypted.integer()? != 0 {
                return Err(Error::Unsupported);
            }
            let mut info = encrypted.sequence()?;
            if info.read(6)? != DATA {
                return Err(Error::Unsupported);
            }
            let alg = info.encoded(0x30)?;
            let ciphertext = info.read(0x80)?;
            info.finish()?;
            encrypted.finish()?;
            decrypt_pbe(alg, ciphertext, password)?
        }
        _ => return Err(Error::Unsupported),
    };
    wrapper.finish()?;
    Ok(output)
}

fn iterations(value: u32) -> Result<u32> {
    if value == 0 || value > MAX_ITERATIONS {
        Err(Error::Limit)
    } else {
        Ok(value)
    }
}

fn check_password(password: &str) -> Result<()> {
    if password.len() > 1024 || password.contains('\0') {
        Err(Error::Limit)
    } else {
        Ok(())
    }
}

fn decrypt_pbe(algorithm_der: &[u8], ciphertext: &[u8], password: &str) -> Result<Vec<u8>> {
    check_password(password)?;
    if ciphertext.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let mut encoded = Der::new(algorithm_der);
    let mut alg = encoded.sequence()?;
    encoded.finish()?;
    let id = alg.read(6)?;
    if id == PBE_SHA1_3DES {
        let mut parameters = alg.sequence()?;
        alg.finish()?;
        let salt = parameters.read(4)?;
        if salt.is_empty() || salt.len() > 64 {
            return Err(Error::Limit);
        }
        let rounds = iterations(parameters.integer()?)?;
        parameters.finish()?;
        let mut password: Vec<u8> = password
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_be_bytes)
            .collect();
        let result = (|| {
            let mut key: [u8; 24] = kdf::pkcs12_kdf(Hash::Sha1, &password, salt, 1, rounds, 24)?
                .try_into()
                .map_err(|_| Error::InvalidKey)?;
            let iv: [u8; 8] = kdf::pkcs12_kdf(Hash::Sha1, &password, salt, 2, rounds, 8)?
                .try_into()
                .map_err(|_| Error::InvalidKey)?;
            let result = crate::des::decrypt_cbc(&key, &iv, ciphertext);
            key.fill(0);
            result
        })();
        password.fill(0);
        return result;
    }
    if id != PBES2 {
        return Err(Error::Unsupported);
    }
    let mut params = alg.sequence()?;
    alg.finish()?;
    let mut kdf_alg = params.sequence()?;
    if kdf_alg.read(6)? != PBKDF2 {
        return Err(Error::Unsupported);
    }
    let mut kdf_params = kdf_alg.sequence()?;
    kdf_alg.finish()?;
    let salt = kdf_params.read(4)?;
    if salt.is_empty() || salt.len() > 64 {
        return Err(Error::Limit);
    }
    let rounds = iterations(kdf_params.integer()?)?;
    let explicit_len = if kdf_params.peek() == Some(2) {
        Some(kdf_params.integer()? as usize)
    } else {
        None
    };
    let hash = if kdf_params.empty() {
        Hash::Sha1
    } else {
        let mut prf = kdf_params.sequence()?;
        let hash = match prf.read(6)? {
            HMAC_SHA1 => Hash::Sha1,
            HMAC_SHA256 => Hash::Sha256,
            _ => return Err(Error::Unsupported),
        };
        if !prf.empty() && !prf.read(5)?.is_empty() {
            return Err(Error::InvalidEncoding);
        }
        prf.finish()?;
        hash
    };
    kdf_params.finish()?;
    let mut cipher = params.sequence()?;
    params.finish()?;
    let len = match cipher.read(6)? {
        AES128_CBC => 16,
        AES192_CBC => 24,
        AES256_CBC => 32,
        _ => return Err(Error::Unsupported),
    };
    if explicit_len.is_some_and(|n| n != len) {
        return Err(Error::InvalidEncoding);
    }
    let iv: &[u8; 16] = cipher
        .read(4)?
        .try_into()
        .map_err(|_| Error::InvalidEncoding)?;
    cipher.finish()?;
    let mut key = kdf::pbkdf2(hash, password.as_bytes(), salt, rounds, len)?;
    let result = aes::decrypt_cbc(&key, iv, ciphertext);
    key.fill(0);
    result
}

fn encrypt_pbe(
    data: &[u8],
    password: &str,
    salt: &[u8; 16],
    iv: &[u8; 16],
    rounds: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    check_password(password)?;
    let rounds = iterations(rounds)?;
    if data.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let kdf_params = sequence(&[
        tlv(4, salt),
        integer(rounds),
        algorithm(HMAC_SHA256, tlv(5, &[])),
    ]);
    let params = sequence(&[
        algorithm(PBKDF2, kdf_params),
        algorithm(AES256_CBC, tlv(4, iv)),
    ]);
    let mut key = kdf::pbkdf2(Hash::Sha256, password.as_bytes(), salt, rounds, 32)?;
    let result = aes::encrypt_cbc(&key, iv, data);
    key.fill(0);
    Ok((algorithm(PBES2, params), result?))
}

pub fn encrypt_pkcs8(
    data: &[u8],
    password: &str,
    random: &mut impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<Vec<u8>> {
    let mut salt = [0; 16];
    let mut iv = [0; 16];
    random(&mut salt)?;
    random(&mut iv)?;
    let (alg, ciphertext) = encrypt_pbe(data, password, &salt, &iv, 2048)?;
    Ok(sequence(&[alg, tlv(4, &ciphertext)]))
}

pub fn decrypt_pkcs8(data: &[u8], password: &str) -> Result<Vec<u8>> {
    if data.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let mut outer = Der::new(data);
    let mut seq = outer.sequence()?;
    outer.finish()?;
    let algorithm = seq.encoded(0x30)?;
    let value = seq.read(4)?;
    seq.finish()?;
    decrypt_pbe(algorithm, value, password)
}

fn pfx_parts(data: &[u8]) -> Result<(&[u8], Der<'_>)> {
    if data.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let mut input = Der::new(data);
    let mut pfx = input.sequence()?;
    input.finish()?;
    if pfx.integer()? != 3 {
        return Err(Error::Unsupported);
    }
    let mut auth = pfx.sequence()?;
    if auth.read(6)? != DATA {
        return Err(Error::Unsupported);
    }
    let mut wrapper = Der::new(auth.read(0xa0)?);
    auth.finish()?;
    let data = wrapper.read(4)?;
    wrapper.finish()?;
    let mac = pfx.sequence()?;
    pfx.finish()?;
    Ok((data, mac))
}

pub fn is_pfx(data: &[u8]) -> bool {
    pfx_parts(data).is_ok()
}

fn mac_bytes(hash: Hash, password: &str, salt: &[u8], rounds: u32, data: &[u8]) -> Result<Vec<u8>> {
    check_password(password)?;
    let mut password: Vec<u8> = password
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_be_bytes)
        .collect();
    let result = kdf::pkcs12_kdf(hash, &password, salt, 3, rounds, hash.len());
    password.fill(0);
    let mut key = result?;
    let mac = hash.hmac(&key, data);
    key.fill(0);
    Ok(mac)
}

fn authenticated_data<'a>(data: &'a [u8], password: &str) -> Result<&'a [u8]> {
    let (auth, mut mac) = pfx_parts(data)?;
    let mut digest_info = mac.sequence()?;
    let mut algorithm = digest_info.sequence()?;
    let hash = match algorithm.read(6)? {
        SHA1 => Hash::Sha1,
        SHA256 => Hash::Sha256,
        _ => return Err(Error::Unsupported),
    };
    if !algorithm.empty() && !algorithm.read(5)?.is_empty() {
        return Err(Error::InvalidEncoding);
    }
    algorithm.finish()?;
    let expected = digest_info.read(4)?;
    digest_info.finish()?;
    let salt = mac.read(4)?;
    if salt.is_empty() || salt.len() > 64 || expected.len() != hash.len() {
        return Err(Error::InvalidEncoding);
    }
    let rounds = if mac.empty() {
        1
    } else {
        iterations(mac.integer()?)?
    };
    mac.finish()?;
    let actual = mac_bytes(hash, password, salt, rounds, auth)?;
    let difference = actual
        .iter()
        .zip(expected)
        .fold(0u8, |diff, (a, b)| diff | (a ^ b));
    if difference != 0 {
        return Err(Error::AuthenticationFailed);
    }
    Ok(auth)
}

pub fn verify_password(data: &[u8], password: &str) -> Result<()> {
    authenticated_data(data, password).map(|_| ())
}

fn attributes(reader: &mut Der<'_>) -> Result<Attributes> {
    let mut attrs = Attributes::default();
    if reader.empty() {
        return Ok(attrs);
    }
    let mut set = Der::new(reader.read(0x31)?);
    let mut count = 0;
    while !set.empty() {
        count += 1;
        if count > 16 {
            return Err(Error::Limit);
        }
        let mut entry = set.sequence()?;
        let id = entry.read(6)?;
        let mut values = Der::new(entry.read(0x31)?);
        entry.finish()?;
        match id {
            FRIENDLY_NAME => {
                let name = values.read(0x1e)?;
                if name.len() % 2 != 0 || name.len() > 1024 || attrs.friendly_name.is_some() {
                    return Err(Error::InvalidEncoding);
                }
                let units: Vec<u16> = name
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes)
                    .collect();
                if units.iter().any(|unit| (0xd800..=0xdfff).contains(unit)) {
                    return Err(Error::InvalidEncoding);
                }
                attrs.friendly_name =
                    Some(String::from_utf16(&units).map_err(|_| Error::InvalidEncoding)?);
            }
            LOCAL_KEY_ID => {
                if attrs.local_key_id.is_some() {
                    return Err(Error::InvalidEncoding);
                }
                let bytes = values.read(4)?;
                if bytes.is_empty() || bytes.len() > 128 {
                    return Err(Error::Limit);
                }
                attrs.local_key_id = Some(bytes.to_vec());
            }
            _ => return Err(Error::Unsupported),
        }
        values.finish()?;
    }
    Ok(attrs)
}

pub fn import(data: &[u8], password: &str) -> Result<Vec<Bag>> {
    let auth = authenticated_data(data, password)?;
    let mut input = Der::new(auth);
    let mut safe = input.sequence()?;
    input.finish()?;
    let mut bags = Vec::new();
    let mut content_count = 0;
    while !safe.empty() {
        content_count += 1;
        if content_count > MAX_BAGS {
            return Err(Error::Limit);
        }
        let mut content = decode_content(safe.encoded(0x30)?, password)?;
        let result = (|| {
            let mut inner = Der::new(&content);
            let mut contents = inner.sequence()?;
            inner.finish()?;
            while !contents.empty() {
                if bags.len() >= MAX_BAGS {
                    return Err(Error::Limit);
                }
                let mut bag = contents.sequence()?;
                let id = bag.read(6)?;
                let value = bag.read(0xa0)?;
                let attributes = attributes(&mut bag)?;
                bag.finish()?;
                let mut value = Der::new(value);
                let bag = match id {
                    KEY_BAG => Bag::PrivateKey {
                        pkcs8: value.encoded(0x30)?.to_vec(),
                        attributes,
                    },
                    SHROUDED_BAG => Bag::PrivateKey {
                        pkcs8: decrypt_pkcs8(value.encoded(0x30)?, password)?,
                        attributes,
                    },
                    CERT_BAG => {
                        let mut cert = value.sequence()?;
                        if cert.read(6)? != X509_CERT {
                            return Err(Error::Unsupported);
                        }
                        let mut bytes = Der::new(cert.read(0xa0)?);
                        cert.finish()?;
                        let der = bytes.read(4)?.to_vec();
                        bytes.finish()?;
                        Bag::Certificate { der, attributes }
                    }
                    _ => return Err(Error::Unsupported),
                };
                value.finish()?;
                bags.push(bag);
            }
            Ok(())
        })();
        content.fill(0);
        result?;
    }
    Ok(bags)
}

fn encode_attributes(attrs: &Attributes) -> Result<Vec<u8>> {
    let mut entries = Vec::new();
    if let Some(name) = &attrs.friendly_name {
        if name.chars().any(|scalar| u32::from(scalar) > 0xffff) {
            return Err(Error::InvalidEncoding);
        }
        let bytes: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
        if bytes.len() > 1024 {
            return Err(Error::Limit);
        }
        entries.push(sequence(&[
            oid(FRIENDLY_NAME),
            tlv(0x31, &tlv(0x1e, &bytes)),
        ]));
    }
    if let Some(id) = &attrs.local_key_id {
        if id.is_empty() || id.len() > 128 {
            return Err(Error::Limit);
        }
        entries.push(sequence(&[oid(LOCAL_KEY_ID), tlv(0x31, &tlv(4, id))]));
    }
    entries.sort();
    Ok(if entries.is_empty() {
        Vec::new()
    } else {
        tlv(0x31, &entries.concat())
    })
}

pub fn export(
    bags: &[Bag],
    password: &str,
    random: &mut impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<Vec<u8>> {
    check_password(password)?;
    if bags.len() > MAX_BAGS {
        return Err(Error::Limit);
    }
    let mut entries = Vec::new();
    for bag in bags {
        let (id, value, attrs) = match bag {
            Bag::PrivateKey { pkcs8, attributes } => (
                SHROUDED_BAG,
                encrypt_pkcs8(pkcs8, password, random)?,
                attributes,
            ),
            Bag::Certificate { der, attributes } => (
                CERT_BAG,
                sequence(&[oid(X509_CERT), tlv(0xa0, &tlv(4, der))]),
                attributes,
            ),
        };
        entries.extend(sequence(&[
            oid(id),
            tlv(0xa0, &value),
            encode_attributes(attrs)?,
        ]));
        if entries.len() > MAX_BYTES {
            return Err(Error::Limit);
        }
    }
    let auth = sequence(&[data_content(&tlv(0x30, &entries))]);
    let mut salt = [0; 16];
    random(&mut salt)?;
    let rounds = 2048;
    let digest = mac_bytes(Hash::Sha256, password, &salt, rounds, &auth)?;
    let digest_info = sequence(&[algorithm(SHA256, tlv(5, &[])), tlv(4, &digest)]);
    let mac = sequence(&[digest_info, tlv(4, &salt), integer(rounds)]);
    let result = sequence(&[integer(3), data_content(&auth), mac]);
    if result.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_names_require_bmp_scalars() {
        let valid = Attributes {
            friendly_name: Some("Clé".into()),
            local_key_id: None,
        };
        assert_eq!(
            attributes(&mut Der::new(&encode_attributes(&valid).unwrap())),
            Ok(valid)
        );
        let invalid = Attributes {
            friendly_name: Some("🔑".into()),
            local_key_id: None,
        };
        assert_eq!(encode_attributes(&invalid), Err(Error::InvalidEncoding));
        for units in [
            &[0xd8, 0x3d, 0xdd, 0x11][..],
            &[0xd8, 0x3d][..],
            &[0xdd, 0x11][..],
        ] {
            let attr = tlv(
                0x31,
                &sequence(&[oid(FRIENDLY_NAME), tlv(0x31, &tlv(0x1e, units))]),
            );
            assert_eq!(
                attributes(&mut Der::new(&attr)),
                Err(Error::InvalidEncoding)
            );
        }
    }
}
