// SPDX-License-Identifier: GPL-3.0-or-later
//! HKDF (RFC 5869) and the TLS 1.3 labelled derivations of RFC 8446 section 7.1.
use crate::pk::HashAlgorithm;
use crate::{Error, Result};

/// `HKDF-Extract(salt, IKM)`.
pub fn hkdf_extract(hash: HashAlgorithm, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    hash.hmac(salt, &[ikm])
}

/// `HKDF-Expand(PRK, info, L)`; `L` is limited to 255 hash blocks.
pub fn hkdf_expand(hash: HashAlgorithm, prk: &[u8], info: &[u8], length: usize) -> Result<Vec<u8>> {
    let block = hash.digest(&[]).len();
    if length > 255 * block || prk.len() < block {
        return Err(Error::InvalidInput);
    }
    let mut output = Vec::with_capacity(length);
    let mut previous = Vec::new();
    let mut counter = 1u8;
    while output.len() < length {
        previous = hash.hmac(prk, &[&previous, info, &[counter]]);
        let take = previous.len().min(length - output.len());
        output.extend_from_slice(&previous[..take]);
        // The length check above keeps the counter at or below 255.
        counter = counter.wrapping_add(1);
    }
    Ok(output)
}

/// `HKDF-Expand-Label(Secret, Label, Context, Length)`. The `tls13 ` prefix is
/// added here.
pub fn hkdf_expand_label(
    hash: HashAlgorithm,
    secret: &[u8],
    label: &str,
    context: &[u8],
    length: usize,
) -> Result<Vec<u8>> {
    let full = label.len() + 6;
    if label.is_empty() || full > 255 || context.len() > 255 {
        return Err(Error::InvalidInput);
    }
    let encoded = u16::try_from(length).map_err(|_| Error::InvalidInput)?;
    let mut info = encoded.to_be_bytes().to_vec();
    info.push(full as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label.as_bytes());
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    hkdf_expand(hash, secret, &info, length)
}

/// `Derive-Secret(Secret, Label, Messages)`.
pub fn derive_secret(
    hash: HashAlgorithm,
    secret: &[u8],
    label: &str,
    messages: &[u8],
) -> Result<Vec<u8>> {
    let transcript = hash.digest(messages);
    hkdf_expand_label(hash, secret, label, &transcript, transcript.len())
}

/// The early, handshake and main secrets of one connection.
#[derive(Clone)]
pub(super) struct Schedule {
    pub hash: HashAlgorithm,
    secret: Vec<u8>,
}

impl Schedule {
    /// Start from a pre-shared key, or from zeros without one.
    pub fn new(hash: HashAlgorithm, psk: Option<&[u8]>) -> Self {
        let zeros = vec![0; hash.digest(&[]).len()];
        let secret = hkdf_extract(hash, &zeros, psk.unwrap_or(&zeros));
        Self { hash, secret }
    }

    /// Move to the next stage: `HKDF-Extract(Derive-Secret(., "derived", ""), ikm)`.
    pub fn advance(&mut self, ikm: Option<&[u8]>) -> Result<()> {
        let salt = derive_secret(self.hash, &self.secret, "derived", &[])?;
        let zeros = vec![0; salt.len()];
        self.secret = hkdf_extract(self.hash, &salt, ikm.unwrap_or(&zeros));
        Ok(())
    }

    pub fn derive(&self, label: &str, messages: &[u8]) -> Result<Vec<u8>> {
        derive_secret(self.hash, &self.secret, label, messages)
    }
}

/// The HMAC of a transcript hash under the finished key of `base`.
pub(super) fn finished_mac(hash: HashAlgorithm, base: &[u8], transcript: &[u8]) -> Result<Vec<u8>> {
    let key = hkdf_expand_label(hash, base, "finished", &[], hash.digest(&[]).len())?;
    Ok(hash.hmac(&key, &[&hash.digest(transcript)]))
}

/// The PSK binder of a resumption ClientHello (RFC 8446 section 4.2.11.2).
/// `covered` is the transcript so far followed by the ClientHello without its
/// binders list.
pub(super) fn binder(hash: HashAlgorithm, psk: &[u8], covered: &[u8]) -> Result<Vec<u8>> {
    let key = Schedule::new(hash, Some(psk)).derive("res binder", &[])?;
    finished_mac(hash, &key, covered)
}

/// Compare authentication tags without an early exit.
pub(super) fn equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}
