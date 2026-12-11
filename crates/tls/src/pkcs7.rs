// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded PKCS#7/CMS SignedData and PE32+ Authenticode verification.
use crate::der::{self, Reader};
use crate::pk::{self, HashAlgorithm, SignatureAlgorithm};
use crate::x509::{self, Certificate, Purpose};
use crate::{Error, Result};
use sha2::{Digest, Sha256};

const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1];
const SPC_INDIRECT: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4];
const SPC_PE_IMAGE: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 15];
const CONTENT_TYPE_ATTR: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 3];
const MESSAGE_DIGEST_ATTR: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 4];

#[derive(Clone, Debug)]
pub struct VerifiedSignedData {
    pub content: Vec<u8>,
    pub chain: Vec<Certificate>,
}

pub fn verify_signed_data(
    input: &[u8],
    detached: Option<&[u8]>,
    roots: &[Certificate],
    now: i64,
    purpose: Purpose,
) -> Result<VerifiedSignedData> {
    verify(input, detached, roots, now, purpose, DATA)
}

fn verify(
    input: &[u8],
    detached: Option<&[u8]>,
    roots: &[Certificate],
    now: i64,
    purpose: Purpose,
    expected_type: &[u8],
) -> Result<VerifiedSignedData> {
    if input.len() > 8 * 1024 * 1024 || detached.is_some_and(|bytes| bytes.len() > 64 * 1024 * 1024)
    {
        return Err(Error::Limit);
    }
    der::validate(input)?;
    let mut envelope = Reader::new(input);
    let mut content_info = Reader::new(envelope.expect(0x30)?.value);
    envelope.finish()?;
    if content_info.expect(6)?.value != SIGNED_DATA {
        return Err(Error::Unsupported);
    }
    let mut wrapper = Reader::new(content_info.expect(0xa0)?.value);
    content_info.finish()?;
    let mut signed = Reader::new(wrapper.expect(0x30)?.value);
    wrapper.finish()?;
    if x509::integer(signed.expect(2)?.value)? != 1 {
        return Err(Error::Unsupported);
    }
    let mut algorithms = Reader::new(signed.expect(0x31)?.value);
    if x509::hash_algorithm(algorithms.expect(0x30)?.value)? != HashAlgorithm::Sha256 {
        return Err(Error::Unsupported);
    }
    algorithms.finish()?;
    let mut encapsulated = Reader::new(signed.expect(0x30)?.value);
    let content_type = encapsulated.expect(6)?.value;
    if content_type != expected_type {
        return Err(Error::Unsupported);
    }
    let (content, digest_content) = if encapsulated.is_empty() {
        if expected_type != DATA {
            return Err(Error::InvalidInput);
        }
        let bytes = detached.ok_or(Error::InvalidInput)?;
        (bytes, bytes)
    } else {
        if detached.is_some() {
            return Err(Error::InvalidInput);
        }
        let mut embedded = Reader::new(encapsulated.expect(0xa0)?.value);
        let (content, hash_input) = if expected_type == DATA {
            let octets = embedded.expect(4)?.value;
            (octets, octets)
        } else {
            // PKCS#7 ContentInfo carries the ASN.1 value directly, rather than
            // CMS's OCTET STRING. Its digest covers the contents of that value.
            let indirect = embedded.expect(0x30)?;
            (indirect.encoded, indirect.value)
        };
        embedded.finish()?;
        (content, hash_input)
    };
    encapsulated.finish()?;
    let mut certificates = Reader::new(signed.expect(0xa0)?.value);
    let mut certs = Vec::new();
    let mut previous: Option<&[u8]> = None;
    while !certificates.is_empty() {
        if certs.len() >= 64 {
            return Err(Error::Limit);
        }
        let encoded = certificates.expect(0x30)?.encoded;
        if previous.is_some_and(|prev| prev >= encoded) {
            return Err(Error::InvalidDer);
        }
        previous = Some(encoded);
        certs.push(Certificate::parse(encoded)?);
    }
    let mut signers = Reader::new(signed.expect(0x31)?.value);
    signed.finish()?;
    let mut signer = Reader::new(signers.expect(0x30)?.value);
    signers.finish()?;
    if x509::integer(signer.expect(2)?.value)? != 1 {
        return Err(Error::Unsupported);
    }
    let mut identity = Reader::new(signer.expect(0x30)?.value);
    let issuer = identity.expect(0x30)?.encoded;
    let serial = x509::unsigned_integer(identity.expect(2)?.value)?;
    identity.finish()?;
    if x509::hash_algorithm(signer.expect(0x30)?.value)? != HashAlgorithm::Sha256 {
        return Err(Error::Unsupported);
    }
    let auth = signer.read()?;
    let mut attrs = Vec::new();
    let (algorithm, signature_input) = if auth.tag == 0xa0 {
        verify_attributes(auth.value, content_type, digest_content)?;
        // RFC 5652: signature covers the complete SET OF encoding, with
        // the universal SET tag replacing the context-specific field tag.
        attrs.extend_from_slice(auth.encoded);
        attrs[0] = 0x31;
        der::validate(&attrs)?;
        (signer.expect(0x30)?.value, attrs.as_slice())
    } else if auth.tag == 0x30 && expected_type == DATA {
        (auth.value, digest_content)
    } else {
        return Err(Error::InvalidDer);
    };
    let signature_algorithm = parse_signature_algorithm(algorithm)?;
    let signature = signer.expect(4)?.value;
    if !signer.is_empty() {
        // Unsigned attributes are not relied upon (e.g. timestamps), but
        // their implicit SET OF must still have canonical DER ordering.
        let unsigned = signer.expect(0xa1)?;
        let mut canonical = unsigned.encoded.to_vec();
        canonical[0] = 0x31;
        der::validate(&canonical)?;
    }
    signer.finish()?;
    let mut matching = certs
        .iter()
        .filter(|cert| cert.issuer == issuer && cert.serial == serial);
    let leaf = matching.next().ok_or(Error::InvalidCertificate)?;
    if matching.next().is_some() {
        return Err(Error::InvalidCertificate);
    }
    pk::verify(
        &leaf.public_key,
        signature_algorithm,
        signature_input,
        signature,
    )?;
    let chain = x509::verify_chain(leaf, &certs, roots, now, purpose, None)?;
    Ok(VerifiedSignedData {
        content: content.to_vec(),
        chain,
    })
}

fn parse_signature_algorithm(encoded: &[u8]) -> Result<SignatureAlgorithm> {
    let mut reader = Reader::new(encoded);
    if reader.expect(6)?.value == [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1] {
        if !reader.is_empty() && !reader.expect(5)?.value.is_empty() {
            return Err(Error::InvalidDer);
        }
        reader.finish()?;
        return Ok(SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256));
    }
    match x509::signature_algorithm(encoded)? {
        alg @ (SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256)
        | SignatureAlgorithm::RsaPss(HashAlgorithm::Sha256)
        | SignatureAlgorithm::EcdsaP256(HashAlgorithm::Sha256)) => Ok(alg),
        _ => Err(Error::Unsupported),
    }
}

fn verify_attributes(encoded: &[u8], content_type: &[u8], content: &[u8]) -> Result<()> {
    let mut attributes = Reader::new(encoded);
    let expected_digest = Sha256::digest(content);
    let mut have_type = false;
    let mut have_digest = false;
    let mut seen = Vec::new();
    let mut previous: Option<&[u8]> = None;
    while !attributes.is_empty() {
        let element = attributes.expect(0x30)?;
        if previous.is_some_and(|prev| prev > element.encoded) || seen.len() >= 64 {
            return Err(Error::InvalidDer);
        }
        previous = Some(element.encoded);
        let mut attribute = Reader::new(element.value);
        let oid = attribute.expect(6)?.value;
        if seen.contains(&oid) {
            return Err(Error::InvalidDer);
        }
        seen.push(oid);
        let mut values = Reader::new(attribute.expect(0x31)?.value);
        attribute.finish()?;
        match oid {
            CONTENT_TYPE_ATTR => {
                if values.expect(6)?.value != content_type {
                    return Err(Error::InvalidSignature);
                }
                values.finish()?;
                have_type = true;
            }
            MESSAGE_DIGEST_ATTR => {
                if values.expect(4)?.value != &expected_digest[..] {
                    return Err(Error::BadDigest);
                }
                values.finish()?;
                have_digest = true;
            }
            _ if values.is_empty() => return Err(Error::InvalidDer),
            _ => {}
        }
    }
    if !have_type || !have_digest {
        return Err(Error::InvalidSignature);
    }
    Ok(())
}

struct PeLayout {
    checksum: usize,
    security_directory: usize,
    headers: usize,
    image_sections: Vec<(usize, usize)>,
    certificate: Option<(usize, usize)>,
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(offset..offset.checked_add(2).ok_or(Error::InvalidInput)?)
            .ok_or(Error::InvalidInput)?
            .try_into()
            .map_err(|_| Error::InvalidInput)?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset.checked_add(4).ok_or(Error::InvalidInput)?)
            .ok_or(Error::InvalidInput)?
            .try_into()
            .map_err(|_| Error::InvalidInput)?,
    ))
}

fn layout(pe: &[u8]) -> Result<PeLayout> {
    if pe.len() > 64 * 1024 * 1024 {
        return Err(Error::Limit);
    }
    if pe.get(..2) != Some(b"MZ") {
        return Err(Error::InvalidInput);
    }
    let nt = read_u32(pe, 0x3c)? as usize;
    if nt < 64 || pe.get(nt..nt + 4) != Some(b"PE\0\0") {
        return Err(Error::InvalidInput);
    }
    let num_sections = usize::from(read_u16(pe, nt + 6)?);
    let optional_size = usize::from(read_u16(pe, nt + 20)?);
    let optional = nt + 24;
    let directories = read_u32(pe, optional + 108)? as usize;
    if num_sections > 96
        || optional_size < 152
        || read_u16(pe, optional)? != 0x20b
        || directories < 5
        || directories > (optional_size - 112) / 8
    {
        return Err(Error::InvalidInput);
    }
    let section_table = optional + optional_size;
    let headers = read_u32(pe, optional + 60)? as usize;
    let checksum = optional + 64;
    let security_directory = optional + 112 + 4 * 8;
    if headers < section_table + num_sections * 40 || headers > pe.len() {
        return Err(Error::InvalidInput);
    }
    let cert_start = read_u32(pe, security_directory)? as usize;
    let cert_size = read_u32(pe, security_directory + 4)? as usize;
    let certificate = match (cert_start, cert_size) {
        (0, 0) => None,
        (start, size)
            if start >= headers
                && start.is_multiple_of(8)
                && size >= 8
                && size.is_multiple_of(8)
                && start.checked_add(size) == Some(pe.len()) =>
        {
            Some((start, size))
        }
        _ => return Err(Error::InvalidInput),
    };
    let image_end = certificate.map_or(pe.len(), |(start, _)| start);
    let mut image_sections = Vec::new();
    for i in 0..num_sections {
        let section = section_table + i * 40;
        let size = read_u32(pe, section + 16)? as usize;
        let start = read_u32(pe, section + 20)? as usize;
        if size == 0 {
            continue;
        }
        let end = start.checked_add(size).ok_or(Error::InvalidInput)?;
        if start < headers || end > image_end {
            return Err(Error::InvalidInput);
        }
        image_sections.push((start, end));
    }
    image_sections.sort_unstable();
    let mut end = headers;
    for &(start, next_end) in &image_sections {
        // Accept contiguous raw sections, whose Authenticode ordering and
        // sum-of-bytes-hashed treatment coincide without ambiguous gaps.
        if start != end {
            return Err(Error::Unsupported);
        }
        end = next_end;
    }
    Ok(PeLayout {
        checksum,
        security_directory,
        headers,
        image_sections,
        certificate,
    })
}

fn digest_with_layout(pe: &[u8], layout: &PeLayout) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(&pe[..layout.checksum]);
    hash.update(&pe[layout.checksum + 4..layout.security_directory]);
    hash.update(&pe[layout.security_directory + 8..layout.headers]);
    let mut end = layout.headers;
    for &(start, next_end) in &layout.image_sections {
        hash.update(&pe[start..next_end]);
        end = next_end;
    }
    let image_end = layout.certificate.map_or(pe.len(), |(start, _)| start);
    hash.update(&pe[end..image_end]);
    hash.finalize().into()
}

/// Hash PE32+ headers, ordered raw sections and overlay bytes, excluding
/// the checksum, security directory entry and terminal certificate table.
pub fn authenticode_digest(pe: &[u8]) -> Result<[u8; 32]> {
    Ok(digest_with_layout(pe, &layout(pe)?))
}

pub fn verify_authenticode(
    pe: &[u8],
    roots: &[Certificate],
    now: i64,
) -> Result<VerifiedSignedData> {
    let layout = layout(pe)?;
    let (start, size) = layout.certificate.ok_or(Error::NoSignature)?;
    let cert_table = &pe[start..start + size];
    let length = read_u32(cert_table, 0)? as usize;
    if length < 8
        || length > size
        || length.checked_add(7).map(|n| n & !7) != Some(size)
        || read_u16(cert_table, 4)? != 0x0200
        || read_u16(cert_table, 6)? != 0x0002
        || cert_table[length..].iter().any(|b| *b != 0)
    {
        return Err(Error::InvalidInput);
    }
    // Some producers include the zero alignment padding in dwLength. The
    // DER ContentInfo itself identifies its exact encoded length.
    let mut payload = Reader::new(&cert_table[8..length]);
    let signed_data = payload.expect(0x30)?;
    let content_end = 8 + signed_data.encoded.len();
    if size - content_end >= 8 || cert_table[content_end..].iter().any(|b| *b != 0) {
        return Err(Error::InvalidDer);
    }
    let verified = verify(
        signed_data.encoded,
        None,
        roots,
        now,
        Purpose::CodeSigning,
        SPC_INDIRECT,
    )?;
    let mut outer = Reader::new(&verified.content);
    let mut indirect = Reader::new(outer.expect(0x30)?.value);
    outer.finish()?;
    let mut data = Reader::new(indirect.expect(0x30)?.value);
    if data.expect(6)?.value != SPC_PE_IMAGE {
        return Err(Error::Unsupported);
    }
    // This local profile admits absent optional SpcPeImageData only.
    // Its flags and link structures have separate semantics that cannot
    // be treated as an opaque, unchecked ASN.1 value.
    if !data.is_empty() {
        return Err(Error::Unsupported);
    }
    data.finish()?;
    let mut digest_info = Reader::new(indirect.expect(0x30)?.value);
    indirect.finish()?;
    if x509::hash_algorithm(digest_info.expect(0x30)?.value)? != HashAlgorithm::Sha256 {
        return Err(Error::Unsupported);
    }
    let expected = digest_info.expect(4)?.value;
    digest_info.finish()?;
    if expected != digest_with_layout(pe, &layout) {
        return Err(Error::BadDigest);
    }
    Ok(verified)
}
