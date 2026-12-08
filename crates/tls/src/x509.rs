// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit-anchor certificate validation using the RFC 5280 certificate format.
use crate::der::{self, Reader, Tlv};
use crate::pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm};
use crate::{Error, Result};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Any,
    ServerAuth,
    ClientAuth,
    CodeSigning,
}

#[derive(Clone, Debug)]
pub struct Certificate {
    pub der: Vec<u8>,
    pub tbs: Vec<u8>,
    pub issuer: Vec<u8>,
    pub subject: Vec<u8>,
    pub serial: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
    pub public_key: PublicKey,
    pub common_name: Option<String>,
    pub dns_names: Vec<String>,
    pub ip_addresses: Vec<IpAddr>,
    pub is_ca: bool,
    pub path_len: Option<u32>,
    pub key_usage: Option<u16>,
    pub extended_key_usage: Option<Vec<Purpose>>,
    signature_algorithm: SignatureAlgorithm,
    signature: Vec<u8>,
    san_critical: bool,
}

#[derive(Default, Clone, Debug)]
pub struct TrustStore {
    pub roots: Vec<Certificate>,
}

impl TrustStore {
    pub fn new(roots: Vec<Certificate>) -> Self {
        Self { roots }
    }

    pub fn verify_chain(
        &self,
        leaf: &Certificate,
        intermediates: &[Certificate],
        now: i64,
        purpose: Purpose,
        hostname: Option<&str>,
    ) -> Result<Vec<Certificate>> {
        verify_chain(leaf, intermediates, &self.roots, now, purpose, hostname)
    }
}

const RSA_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 10];
const MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 8];
const P256_CURVE: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const P384_CURVE: &[u8] = &[0x2b, 0x81, 4, 0, 0x22];
// RFC 8410 id-Ed25519, used both as the key and the signature algorithm.
const ED25519: &[u8] = &[0x2b, 0x65, 0x70];

pub(crate) fn unsigned_integer(value: &[u8]) -> Result<&[u8]> {
    match value {
        [] => Err(Error::InvalidDer),
        [0, rest @ ..] if !rest.is_empty() && rest[0] & 0x80 != 0 => Ok(rest),
        [0, ..] if value.len() > 1 => Err(Error::InvalidDer),
        [first, ..] if first & 0x80 == 0 => Ok(value),
        _ => Err(Error::InvalidDer),
    }
}

pub(crate) fn integer(value: &[u8]) -> Result<u32> {
    unsigned_integer(value)?
        .iter()
        .try_fold(0u32, |number, byte| {
            number.checked_mul(256)?.checked_add(u32::from(*byte))
        })
        .ok_or(Error::Limit)
}

pub(crate) fn hash_algorithm(encoded: &[u8]) -> Result<HashAlgorithm> {
    let mut algorithm = Reader::new(encoded);
    let oid = algorithm.expect(6)?.value;
    let hash = match oid {
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1] => HashAlgorithm::Sha256,
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2] => HashAlgorithm::Sha384,
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3] => HashAlgorithm::Sha512,
        _ => return Err(Error::Unsupported),
    };
    optional_null(&mut algorithm)?;
    Ok(hash)
}

fn optional_null(reader: &mut Reader<'_>) -> Result<()> {
    if !reader.is_empty() && !reader.expect(5)?.value.is_empty() {
        return Err(Error::InvalidDer);
    }
    reader.finish()
}

pub(crate) fn signature_algorithm(encoded: &[u8]) -> Result<SignatureAlgorithm> {
    let mut algorithm = Reader::new(encoded);
    let oid = algorithm.expect(6)?.value;
    let signature = match oid {
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, n @ 11..=13] => {
            let hash = match n {
                11 => HashAlgorithm::Sha256,
                12 => HashAlgorithm::Sha384,
                _ => HashAlgorithm::Sha512,
            };
            optional_null(&mut algorithm)?;
            SignatureAlgorithm::RsaPkcs1(hash)
        }
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, n @ 2..=4] => {
            let hash = match n {
                2 => HashAlgorithm::Sha256,
                3 => HashAlgorithm::Sha384,
                _ => HashAlgorithm::Sha512,
            };
            algorithm.finish()?;
            SignatureAlgorithm::Ecdsa(hash)
        }
        ED25519 => {
            algorithm.finish()?;
            SignatureAlgorithm::Ed25519
        }
        RSA_PSS => {
            let parameters = algorithm.expect(0x30)?;
            algorithm.finish()?;
            let mut parameters = Reader::new(parameters.value);
            let mut hash = Reader::new(parameters.expect(0xa0)?.value);
            let result = hash_algorithm(hash.expect(0x30)?.value)?;
            hash.finish()?;
            let mut mgf = Reader::new(parameters.expect(0xa1)?.value);
            let mut mgf_algorithm = Reader::new(mgf.expect(0x30)?.value);
            mgf.finish()?;
            if mgf_algorithm.expect(6)?.value != MGF1
                || hash_algorithm(mgf_algorithm.expect(0x30)?.value)? != result
            {
                return Err(Error::Unsupported);
            }
            mgf_algorithm.finish()?;
            let mut salt = Reader::new(parameters.expect(0xa2)?.value);
            let salt_size = integer(salt.expect(2)?.value)?;
            salt.finish()?;
            let digest_size = match result {
                HashAlgorithm::Sha256 => 32,
                HashAlgorithm::Sha384 => 48,
                HashAlgorithm::Sha512 => 64,
            };
            if salt_size != digest_size {
                return Err(Error::Unsupported);
            }
            parameters.finish()?;
            SignatureAlgorithm::RsaPss(result)
        }
        _ => return Err(Error::Unsupported),
    };
    Ok(signature)
}

fn bit_string(value: &[u8]) -> Result<&[u8]> {
    match value {
        [0, data @ ..] if !data.is_empty() => Ok(data),
        _ => Err(Error::InvalidDer),
    }
}

fn parse_key(encoded: &[u8]) -> Result<PublicKey> {
    let mut spki = Reader::new(encoded);
    let mut algorithm = Reader::new(spki.expect(0x30)?.value);
    let key = match algorithm.expect(6)?.value {
        RSA_KEY => {
            optional_null(&mut algorithm)?;
            let mut bits = Reader::new(bit_string(spki.expect(3)?.value)?);
            let mut pair = Reader::new(bits.expect(0x30)?.value);
            bits.finish()?;
            let modulus = unsigned_integer(pair.expect(2)?.value)?.to_vec();
            let exponent = unsigned_integer(pair.expect(2)?.value)?.to_vec();
            pair.finish()?;
            if !(128..=512).contains(&modulus.len())
                || exponent.is_empty()
                || exponent.len() > 8
                || modulus.last().is_none_or(|byte| byte & 1 == 0)
            {
                return Err(Error::InvalidKey);
            }
            PublicKey::Rsa { modulus, exponent }
        }
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1] => {
            let curve = algorithm.expect(6)?.value;
            algorithm.finish()?;
            let point = bit_string(spki.expect(3)?.value)?;
            match curve {
                P256_CURVE => PublicKey::P256(point.try_into().map_err(|_| Error::InvalidKey)?),
                P384_CURVE => PublicKey::P384(point.try_into().map_err(|_| Error::InvalidKey)?),
                _ => return Err(Error::Unsupported),
            }
        }
        ED25519 => {
            algorithm.finish()?;
            PublicKey::Ed25519(
                bit_string(spki.expect(3)?.value)?
                    .try_into()
                    .map_err(|_| Error::InvalidKey)?,
            )
        }
        _ => return Err(Error::Unsupported),
    };
    spki.finish()?;
    pk::validate_public_key(&key)?;
    Ok(key)
}

pub fn name_common_name(name_der: &[u8]) -> Result<Option<String>> {
    der::validate(name_der)?;
    let mut outer = Reader::new(name_der);
    let name = outer.expect(0x30)?;
    outer.finish()?;
    common_name(name.value)
}

fn common_name(name: &[u8]) -> Result<Option<String>> {
    let mut rdns = Reader::new(name);
    let mut result = None;
    while !rdns.is_empty() {
        let mut rdn = Reader::new(rdns.expect(0x31)?.value);
        if rdn.is_empty() {
            return Err(Error::InvalidDer);
        }
        while !rdn.is_empty() {
            let mut pair = Reader::new(rdn.expect(0x30)?.value);
            let oid = pair.expect(6)?.value;
            let value = pair.read()?;
            pair.finish()?;
            if oid == [0x55, 4, 3] {
                let text = match value.tag {
                    0x0c | 0x13 => std::str::from_utf8(value.value)
                        .map_err(|_| Error::InvalidDer)?
                        .to_owned(),
                    0x1e if value.value.len().is_multiple_of(2) => {
                        let units: Vec<u16> = value
                            .value
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| u16::from_be_bytes(*b))
                            .collect();
                        String::from_utf16(&units).map_err(|_| Error::InvalidDer)?
                    }
                    _ => return Err(Error::Unsupported),
                };
                if text.contains('\0') {
                    return Err(Error::InvalidDer);
                }
                result = Some(text);
            }
        }
    }
    Ok(result)
}

fn parse_time(tlv: Tlv<'_>) -> Result<i64> {
    let (year, rest) = match (tlv.tag, tlv.value.len()) {
        (0x17, 13) => {
            let yy = digits(&tlv.value[..2])?;
            (
                if yy >= 50 { 1900 + yy } else { 2000 + yy },
                &tlv.value[2..],
            )
        }
        (0x18, 15) => (digits(&tlv.value[..4])?, &tlv.value[4..]),
        _ => return Err(Error::InvalidDer),
    };
    if rest[10] != b'Z' || year == 0 || (tlv.tag == 0x18 && (1950..=2049).contains(&year)) {
        return Err(Error::InvalidDer);
    }
    let month = digits(&rest[..2])?;
    let day = digits(&rest[2..4])?;
    let hour = digits(&rest[4..6])?;
    let minute = digits(&rest[6..8])?;
    let second = digits(&rest[8..10])?;
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month)
        || !(1..=months[(month - 1) as usize]).contains(&day)
        || hour >= 24
        || minute >= 60
        || second >= 60
    {
        return Err(Error::InvalidDer);
    }
    let years = year - 1;
    let days = 365 * (year - 1970) + years / 4 - years / 100 + years / 400
        - (1969 / 4 - 1969 / 100 + 1969 / 400)
        + months[..(month - 1) as usize].iter().sum::<i64>()
        + day
        - 1;
    Ok(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn digits(bytes: &[u8]) -> Result<i64> {
    bytes.iter().try_fold(0, |number, byte| {
        if byte.is_ascii_digit() {
            Ok(number * 10 + i64::from(byte - b'0'))
        } else {
            Err(Error::InvalidDer)
        }
    })
}

impl Certificate {
    pub fn parse(input: &[u8]) -> Result<Self> {
        if input.len() > 128 * 1024 {
            return Err(Error::Limit);
        }
        der::validate(input)?;
        let mut input_reader = Reader::new(input);
        let mut outer = Reader::new(input_reader.expect(0x30)?.value);
        input_reader.finish()?;
        let tbs = outer.expect(0x30)?;
        let signature_alg = outer.expect(0x30)?;
        let signature_algorithm = signature_algorithm(signature_alg.value)?;
        let signature = bit_string(outer.expect(3)?.value)?.to_vec();
        outer.finish()?;
        let mut body = Reader::new(tbs.value);
        let first = body.read()?;
        let (version, serial) = if first.tag == 0xa0 {
            let mut explicit = Reader::new(first.value);
            let version = integer(explicit.expect(2)?.value)?;
            explicit.finish()?;
            if !(1..=2).contains(&version) {
                return Err(Error::InvalidDer);
            }
            (version, body.expect(2)?)
        } else if first.tag == 2 {
            (0, first)
        } else {
            return Err(Error::InvalidDer);
        };
        let serial = unsigned_integer(serial.value)?;
        if serial.len() > 20 || serial == [0] {
            return Err(Error::InvalidCertificate);
        }
        if body.expect(0x30)?.encoded != signature_alg.encoded {
            return Err(Error::InvalidCertificate);
        }
        let issuer = body.expect(0x30)?;
        common_name(issuer.value)?;
        if issuer.value.is_empty() {
            return Err(Error::InvalidCertificate);
        }
        let mut validity = Reader::new(body.expect(0x30)?.value);
        let not_before = parse_time(validity.read()?)?;
        let not_after = parse_time(validity.read()?)?;
        validity.finish()?;
        if not_before > not_after {
            return Err(Error::InvalidCertificate);
        }
        let subject = body.expect(0x30)?;
        let common_name = common_name(subject.value)?;
        let public_key = parse_key(body.expect(0x30)?.value)?;
        let mut cert = Self {
            der: input.to_vec(),
            tbs: tbs.encoded.to_vec(),
            issuer: issuer.encoded.to_vec(),
            subject: subject.encoded.to_vec(),
            serial: serial.to_vec(),
            not_before,
            not_after,
            public_key,
            common_name,
            dns_names: Vec::new(),
            ip_addresses: Vec::new(),
            is_ca: false,
            path_len: None,
            key_usage: None,
            extended_key_usage: None,
            signature_algorithm,
            signature,
            san_critical: false,
        };
        let mut last = 0;
        while !body.is_empty() {
            let extra = body.read()?;
            match extra.tag {
                0x81 | 0x82 if version >= 1 && extra.tag > last => {
                    if extra.value.is_empty()
                        || extra.value[0] > 7
                        || extra.value.len() < 2
                        || extra
                            .value
                            .last()
                            .is_some_and(|byte| byte & ((1 << extra.value[0]) - 1) != 0)
                    {
                        return Err(Error::InvalidDer);
                    }
                }
                0xa3 if version == 2 && extra.tag > last => cert.extensions(extra.value)?,
                _ => return Err(Error::InvalidDer),
            }
            last = extra.tag;
        }
        if (cert.path_len.is_some() && !cert.is_ca)
            || (subject.value.is_empty() && !cert.san_critical)
        {
            return Err(Error::InvalidCertificate);
        }
        Ok(cert)
    }

    fn extensions(&mut self, encoded: &[u8]) -> Result<()> {
        let mut explicit = Reader::new(encoded);
        let mut extensions = Reader::new(explicit.expect(0x30)?.value);
        explicit.finish()?;
        let mut seen = Vec::new();
        if extensions.is_empty() {
            return Err(Error::InvalidDer);
        }
        while !extensions.is_empty() {
            let mut extension = Reader::new(extensions.expect(0x30)?.value);
            let oid = extension.expect(6)?.value;
            if seen.len() >= 128 {
                return Err(Error::Limit);
            }
            if seen.contains(&oid) {
                return Err(Error::InvalidDer);
            }
            seen.push(oid);
            let next = extension.read()?;
            let (critical, value) = match next.tag {
                1 if next.value == [0xff] => (true, extension.expect(4)?.value),
                4 => (false, next.value),
                _ => return Err(Error::InvalidDer),
            };
            extension.finish()?;
            match oid {
                [0x55, 0x1d, 19] => self.basic_constraints(value)?,
                [0x55, 0x1d, 15] => self.parse_key_usage(value)?,
                [0x55, 0x1d, 37] => self.parse_eku(value)?,
                [0x55, 0x1d, 17] => self.parse_san(value, critical)?,
                // Name constraints, policy mappings, policy constraints and
                // inhibitAnyPolicy can restrict path admission. Refuse these
                // unsupported restrictions even if marked noncritical.
                [0x55, 0x1d, 30 | 33 | 36 | 54] => return Err(Error::Unsupported),
                _ if critical => return Err(Error::Unsupported),
                _ => {}
            }
        }
        Ok(())
    }

    fn basic_constraints(&mut self, value: &[u8]) -> Result<()> {
        der::validate(value)?;
        let mut outer = Reader::new(value);
        let mut constraints = Reader::new(outer.expect(0x30)?.value);
        outer.finish()?;
        if !constraints.is_empty() {
            if constraints.expect(1)?.value != [0xff] {
                return Err(Error::InvalidDer);
            }
            self.is_ca = true;
            if !constraints.is_empty() {
                self.path_len = Some(integer(constraints.expect(2)?.value)?);
            }
        }
        constraints.finish()
    }

    fn parse_key_usage(&mut self, value: &[u8]) -> Result<()> {
        der::validate(value)?;
        let mut reader = Reader::new(value);
        let bits = reader.expect(3)?.value;
        reader.finish()?;
        let [unused, bytes @ ..] = bits else {
            return Err(Error::InvalidDer);
        };
        if bytes.is_empty()
            || bytes.len() > 2
            || *unused > 7
            || bytes.len() * 8 - usize::from(*unused) > 9
            || bytes
                .last()
                .is_none_or(|last| last.trailing_zeros() != u32::from(*unused))
        {
            return Err(Error::InvalidDer);
        }
        self.key_usage = Some(bytes.iter().enumerate().fold(0, |mask, (i, b)| {
            mask | (u16::from(b.reverse_bits()) << (8 * i))
        }));
        Ok(())
    }

    fn parse_eku(&mut self, value: &[u8]) -> Result<()> {
        der::validate(value)?;
        let mut reader = Reader::new(value);
        let mut sequence = Reader::new(reader.expect(0x30)?.value);
        reader.finish()?;
        if sequence.is_empty() {
            return Err(Error::InvalidDer);
        }
        let mut purposes = Vec::new();
        while !sequence.is_empty() {
            match sequence.expect(6)?.value {
                [0x55, 0x1d, 37, 0] => purposes.push(Purpose::Any),
                [0x2b, 6, 1, 5, 5, 7, 3, 1] => purposes.push(Purpose::ServerAuth),
                [0x2b, 6, 1, 5, 5, 7, 3, 2] => purposes.push(Purpose::ClientAuth),
                [0x2b, 6, 1, 5, 5, 7, 3, 3] => purposes.push(Purpose::CodeSigning),
                _ => {}
            }
        }
        self.extended_key_usage = Some(purposes);
        Ok(())
    }

    fn parse_san(&mut self, value: &[u8], critical: bool) -> Result<()> {
        self.san_critical = critical;
        der::validate(value)?;
        let mut reader = Reader::new(value);
        let mut names = Reader::new(reader.expect(0x30)?.value);
        reader.finish()?;
        if names.is_empty() {
            return Err(Error::InvalidDer);
        }
        while !names.is_empty() {
            let name = names.read()?;
            match name.tag {
                0x82 => {
                    let dns = std::str::from_utf8(name.value).map_err(|_| Error::InvalidDer)?;
                    if !valid_dns(dns.strip_prefix("*.").unwrap_or(dns)) {
                        return Err(Error::InvalidCertificate);
                    }
                    self.dns_names.push(dns.to_owned());
                }
                0x87 => {
                    let address = match name.value.len() {
                        4 => IpAddr::from(
                            <[u8; 4]>::try_from(name.value).map_err(|_| Error::InvalidDer)?,
                        ),
                        16 => IpAddr::from(
                            <[u8; 16]>::try_from(name.value).map_err(|_| Error::InvalidDer)?,
                        ),
                        _ => return Err(Error::InvalidDer),
                    };
                    self.ip_addresses.push(address);
                }
                // Other RFC 5280 GeneralName choices are outside the
                // supported DNS/IP profile. Reject those explicitly, and
                // distinguish invalid tag forms from valid unsupported ones.
                0xa0 | 0x81 | 0xa3 | 0xa4 | 0xa5 | 0x86 | 0x88 => {
                    return Err(Error::Unsupported);
                }
                _ => return Err(Error::InvalidDer),
            }
        }
        Ok(())
    }

    pub fn matches_hostname(&self, hostname: &str) -> bool {
        if let Ok(address) = hostname.parse::<IpAddr>() {
            return self.ip_addresses.contains(&address);
        }
        let hostname = hostname.strip_suffix('.').unwrap_or(hostname);
        if !valid_dns(hostname) {
            return false;
        }
        self.dns_names.iter().any(|name| {
            if let Some(suffix) = name.strip_prefix("*.") {
                suffix.contains('.')
                    && hostname
                        .split_once('.')
                        .is_some_and(|(_, rest)| rest.eq_ignore_ascii_case(suffix))
            } else {
                name.eq_ignore_ascii_case(hostname)
            }
        })
    }

    fn check_validity(&self, now: i64, purpose: Purpose, issuer: bool) -> Result<()> {
        if now < self.not_before || now > self.not_after {
            return Err(Error::CertificateExpired);
        }
        if issuer && !self.is_ca {
            return Err(Error::InvalidUsage);
        }
        if self.key_usage.is_some_and(|usage| {
            issuer && usage & (1 << 5) == 0 || !issuer && purpose != Purpose::Any && usage & 1 == 0
        }) {
            return Err(Error::InvalidUsage);
        }
        if self.extended_key_usage.as_ref().is_some_and(|eku| {
            purpose != Purpose::Any && !eku.contains(&purpose) && !eku.contains(&Purpose::Any)
        }) {
            return Err(Error::InvalidUsage);
        }
        Ok(())
    }
}

fn valid_dns(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// Construct a bounded leaf-to-anchor chain using exact DER distinguished names.
pub fn verify_chain(
    leaf: &Certificate,
    intermediates: &[Certificate],
    roots: &[Certificate],
    now: i64,
    purpose: Purpose,
    hostname: Option<&str>,
) -> Result<Vec<Certificate>> {
    if intermediates.len() > 64 || roots.len() > 64 {
        return Err(Error::Limit);
    }
    leaf.check_validity(now, purpose, false)?;
    if hostname.is_some_and(|name| !leaf.matches_hostname(name)) {
        return Err(Error::WrongPrincipal);
    }
    let mut chain = vec![leaf];
    let mut budget = 256;
    build_chain(&mut chain, intermediates, roots, now, purpose, &mut budget)?;
    Ok(chain.into_iter().cloned().collect())
}

fn build_chain<'a>(
    chain: &mut Vec<&'a Certificate>,
    intermediates: &'a [Certificate],
    roots: &'a [Certificate],
    now: i64,
    purpose: Purpose,
    budget: &mut usize,
) -> Result<()> {
    let current = *chain.last().ok_or(Error::InvalidCertificate)?;
    if roots.iter().any(|root| root.der == current.der) {
        return Ok(());
    }
    if chain.len() >= 16 {
        return Err(Error::Limit);
    }
    let ca_below = chain
        .iter()
        .skip(1)
        .filter(|cert| cert.is_ca && cert.subject != cert.issuer)
        .count();
    let mut failure = Error::UntrustedRoot;
    for candidate in roots.iter().chain(intermediates) {
        if candidate.subject != current.issuer || chain.iter().any(|cert| cert.der == candidate.der)
        {
            continue;
        }
        *budget = budget.checked_sub(1).ok_or(Error::Limit)?;
        let result = candidate.check_validity(now, purpose, true).and_then(|()| {
            if candidate
                .path_len
                .is_some_and(|len| ca_below > len as usize)
            {
                return Err(Error::InvalidUsage);
            }
            pk::verify(
                &candidate.public_key,
                current.signature_algorithm,
                &current.tbs,
                &current.signature,
            )
        });
        if let Err(error) = result {
            failure = error;
            continue;
        }
        chain.push(candidate);
        match build_chain(chain, intermediates, roots, now, purpose, budget) {
            Ok(()) => return Ok(()),
            Err(error) => failure = error,
        }
        chain.pop();
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validity_time_uses_the_rfc5280_encoding_for_its_year() {
        for (encoded, valid) in [
            (b"\x17\x0d491231235959Z".as_slice(), true),
            (b"\x18\x0f20491231235959Z".as_slice(), false),
            (b"\x18\x0f20500101000000Z".as_slice(), true),
            (b"\x18\x0f19500101000000Z".as_slice(), false),
        ] {
            let mut reader = Reader::new(encoded);
            assert_eq!(parse_time(reader.read().unwrap()).is_ok(), valid);
            reader.finish().unwrap();
        }
    }

    #[test]
    fn noncritical_extensions_cannot_hide_restrictions_or_invalid_san() {
        let mut cert =
            Certificate::parse(include_bytes!("../../../fixtures/pki/server.der")).unwrap();
        for oid in [30, 33, 36, 54] {
            let extension = [0x30, 11, 0x30, 9, 6, 3, 0x55, 0x1d, oid, 4, 2, 0x30, 0];
            assert_eq!(cert.extensions(&extension), Err(Error::Unsupported));
        }
        assert_eq!(
            cert.parse_san(&[0x30, 3, 4, 1, b'a'], false),
            Err(Error::InvalidDer)
        );
        assert_eq!(
            cert.parse_san(&[0x30, 3, 0x81, 1, b'a'], false),
            Err(Error::Unsupported)
        );
    }
}
